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

mod apps;
mod ax;
mod bind;
mod chord;
mod input;
mod menu;
mod outline;
mod personal;
mod select;
mod translate;
mod tree;
mod watch;

use std::cell::Cell;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use objc2_core_foundation::{CGPoint, CGRect};
use objc2_core_graphics::CGEventFlags;

use crate::desktop::{Act, Allowed, Answer, Desktop, Gate, Outcome, Permit, Reach, Stopped};
use crate::guard;
use crate::presence::{self, Person, QUIET, Senses, Way};
use crate::prompt;
use crate::script::{Command, Direction, Selector};

use apps::App;
pub use apps::only as only_apps;
use ax::{Attributes, AxFailure, Element};
use input::Input;
use outline::Limits;
use select::{Found, Purpose, role_word};
use tree::{Node, Reader, Snapshot};
use watch::{Signals, Watcher};

/// How long a command waits for the element it names.
const PATIENCE: Duration = Duration::from_secs(3);
/// How long a command waits for an element whose name the caller has not been shown. Such a
/// name is a guess at what a new mode or pane holds; when it is wrong, the caller gets what the
/// window has that much sooner, and when it is right but late, one more script finds it.
const GUESS_PATIENCE: Duration = Duration::from_millis(1500);
/// How long an app may take from launch to a readable window.
const LAUNCH: Duration = Duration::from_secs(15);
/// How long one copy of a window may take.
const COPY: Duration = Duration::from_millis(1500);
/// A value counts as final once the app has been silent this long and has answered three times
/// with the same value.
const QUIET_VALUE: Duration = Duration::from_millis(12);
/// The same for a whole window, whose parts arrive one after another.
const QUIET_WINDOW: Duration = Duration::from_millis(30);

/// How long the marks, names and states of an app's menus may lag behind a change in the app.
const MENU_LAG: Duration = Duration::from_millis(1000);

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
}

impl Stop {
    fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            nearby: String::new(),
            for_person: false,
            not_given: false,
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
}

/// A model that is refused a value looks for another way to enter it, round after round, where
/// the goal is one that names the value in other words. The person can name it; the model cannot.
const NAME_IT: &str = "\nThe goal has been refused a value before. Do not look for another way to enter one: do what the goal still allows, and tell the person in the say line which value they must name.";

/// The key code of Tab.
const TAB: u16 = 48;

const PASSWORD: &str = "that is a password field, and passwords are neither read nor typed for the person: they must enter it";

struct Target {
    app: App,
    element: Element,
    /// The app was asked to show a window.
    reopened: bool,
    translations: HashMap<String, Vec<String>>,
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
    target: Option<Target>,
    pending: Option<Pending>,
    woken: Option<Instant>,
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
    /// One lock file for each app this process works in, held until the goal is over.
    claims: HashMap<i32, File>,
    /// The person's words for the goal in hand. Without them nothing is withheld on their behalf.
    goal: Option<String>,
    /// The popup of a page whose menu the last click opened, and what the popup is called.
    opened: Option<(Element, String)>,
    /// The values that the lines of this goal have read from the screen.
    reads: Vec<String>,
    /// How many lines of this goal were refused a value that the goal does not give.
    not_given: u32,
    /// The apps that `prepare` started for the goal in hand, until `context` has waited for them.
    starting: Vec<PathBuf>,
    /// The apps that the host let this goal start.
    allowed: Vec<(PathBuf, Permit)>,
    /// What the host let the line in hand act on.
    host: Allowed,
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
            target: None,
            pending: None,
            woken: None,
            acted: None,
            shown: None,
            known: None,
            worked: None,
            held: None,
            halted: None,
            claims: HashMap::new(),
            goal: None,
            opened: None,
            reads: Vec::new(),
            not_given: 0,
            starting: Vec::new(),
            allowed: Vec::new(),
            host: Allowed::default(),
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
        self.pending = None;
        self.woken = None;
        self.known = None;
        self.worked = None;
        let element = Element::app(app.pid);
        let hides_its_tree = apps::hides_its_tree(&app.path);
        if hides_its_tree {
            element.show_tree();
        }
        self.target = Some(Target {
            app,
            element,
            reopened: false,
            translations: HashMap::new(),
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
            // The app builds its tree some time after it was asked for the first time: first its
            // own controls, then the page, which a renderer process sends. Until then the window
            // looks empty, or like a browser without a page.
            let ready = Instant::now() + Duration::from_millis(1500).min(limit);
            loop {
                let seen = self.signals.count();
                let built = self
                    .snapshot(false, COPY)?
                    .is_some_and(|snapshot| snapshot.has_page());
                if built || Instant::now() > ready {
                    break;
                }
                self.signals.wait_after(seen, Duration::from_millis(50));
            }
        }
        Ok(())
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
        let window = self
            .front_window()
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
        let windows = windows.elements();
        let own = focused.element().or_else(|| main.element());
        let has_keyboard = own.is_some();
        Ok(Front {
            window: own.or_else(|| windows.first().cloned()),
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
        self.stop_here(format!("{used}. The keyboard may be somewhere else now, so the line did not run. This is the window now"))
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
        let typed = self.input.text(pid, text, into_text, permit, &mut |event| {
            let limit = Duration::from_millis(500);
            if signals.wait_tap(limit) {
                signals.wait_delivered(event, limit);
            }
            !watch.senses().used_within(QUIET)
        });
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
            Ok(snapshot) => {
                if let (Some(now), Some(pending)) = (&snapshot, &self.pending)
                    && let (Some(changed), Some(before)) = (&pending.page_changed, &pending.before)
                    && !changed.get()
                {
                    changed.set(!now.shows_page_of(before));
                }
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
        if let Some(target) = self.target.as_mut().filter(|target| !target.reopened) {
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
        if self.signals.wait_tap(limit) {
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
            acted && self.signals.quiet_for() >= QUIET_WINDOW || elapsed >= 2 * pending.limit()
        })
    }

    /// Whether the app has shown that it did something with the action.
    fn acted(&self, pending: &Pending) -> bool {
        pending
            .page_changed
            .as_ref()
            .map_or_else(|| self.signals.changed_since(pending.at), Cell::get)
    }

    /// Whether `value` can only be the result of the last action: the app reported a change of the
    /// element after the action, or the element shows something else than before it, or did not
    /// exist before it and the app has reported a change.
    fn is_fresh(&self, pending: &Pending, snapshot: &Snapshot, index: usize, value: &str) -> bool {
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
        self.catch_up();
        let guessed = !selector.name.is_empty()
            && self
                .shown
                .as_ref()
                .is_some_and(|shown| !shown.contains(&selector.name));
        let deadline = Instant::now() + if guessed { GUESS_PATIENCE } else { PATIENCE };
        loop {
            let seen = self.signals.count();
            let settled = self.is_settled();
            let late = Instant::now() >= deadline;
            let mut snapshot = self.snapshot(false, COPY)?;
            let mut found = Found::Nothing;
            if let Some(visible) = &snapshot {
                found = select::find(&visible.nodes, selector, purpose);
                if matches!(found, Found::Nothing | Found::Many(_)) && visible.partial {
                    let whole = self.snapshot(true, COPY)?;
                    if let Some(whole) = whole {
                        found = select::find(&whole.nodes, selector, purpose);
                        snapshot = Some(whole);
                    }
                }
            } else {
                self.ask_for_window();
            }
            let Some(snapshot) = snapshot else {
                if late {
                    return Err(Stop::new(format!(
                        "{} has no window",
                        self.target()?.app.name
                    )));
                }
                self.wait_for_news(seen, None);
                continue;
            };
            if found == Found::Nothing {
                found = self.find_translated(&snapshot, selector, purpose);
            }
            match &found {
                &Found::One { index, control } => {
                    let usable = snapshot.nodes[index].enabled
                        || matches!(purpose, Purpose::Read | Purpose::Scroll);
                    if usable
                        && (settled || late || control && !self.may_be_left_over(&snapshot, index))
                    {
                        return Ok((snapshot, index));
                    }
                    if late {
                        return Err(self.stop_near(
                            &snapshot,
                            format!("{} is disabled", outline::describe(&snapshot.nodes, index)),
                        ));
                    }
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
                        "ambiguous: {} elements match {:?}; add #n or a role",
                        candidates.len(),
                        selector.name
                    );
                    return Err(Stop::near(reason, list.join("\n")));
                }
                Found::Nothing if late => {
                    let role = selector.role.as_deref().unwrap_or("element");
                    return Err(self.stop_near(
                        &snapshot,
                        format!("no {role} named {:?} appeared in 3 seconds", selector.name),
                    ));
                }
                _ => {}
            }
            self.wait_for_news(seen, Some(&snapshot));
        }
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
            pending.at.elapsed() < pending.doubt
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
        Stop::near(reason, outline::render(app, nodes, &NEARBY))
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
        Ok(Outcome::Done)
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
            {
                return Ok(());
            }
            self.wait_for_news(seen, snapshot.as_deref());
        }
    }

    fn click(&mut self, selector: &Selector, gate: &mut Gate) -> Result<Outcome, Stop> {
        let mut tries = 0;
        loop {
            let (snapshot, index) = self.locate(selector, Purpose::Click)?;
            if self.gave_way()? {
                continue;
            }
            self.check_press(&snapshot, index)?;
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
            match self.press(&snapshot, index, &permit) {
                Ok(()) => {
                    if matches!(
                        snapshot.nodes[index].role.as_str(),
                        "AXTextField" | "AXTextArea" | "AXComboBox"
                    ) {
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
                    }
                    let event = (self.input.posted > posted).then_some(self.input.posted);
                    let mut pending = Pending {
                        before: Some(snapshot.clone()),
                        event,
                        ..Pending::new(kind, at)
                    };
                    pending.page_changed = snapshot.page_of(index).map(|_| Cell::new(false));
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
        let pressed = match node.role.as_str() {
            "AXRow" if node.selected => Err(AxFailure::Refused),
            "AXRow" => select_row(snapshot, index, permit),
            "AXTextField" | "AXTextArea" | "AXComboBox" => {
                element.set_flag("AXFocused", true, permit)
            }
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

    /// Makes sure that keys we post reach the target window. Returns the app's process.
    fn take_keyboard(&mut self) -> Result<i32, Stop> {
        let target = self.target()?;
        let pid = target.app.pid;
        // Keys that follow keys go to the same place, and asking would wait for the app to work
        // through the ones before.
        let typing = self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.event.is_some() && pending.kind != Kind::Change);
        if typing || target.believes_active() {
            return Ok(pid);
        }
        let window = self
            .front_window()
            .and_then(|window| input::window_number(&window));
        if !rouse(pid, window, false) {
            apps::activate(pid);
        }
        self.woken = Some(Instant::now());
        self.round_trips();
        Ok(pid)
    }

    fn type_text(&mut self, text: &str, gate: &mut Gate) -> Result<Outcome, Stop> {
        self.catch_up();
        // A chord or a step to other content may still be opening the window the text is for.
        if let Some(pending) = self
            .pending
            .as_ref()
            .filter(|pending| matches!(pending.kind, Kind::Chord | Kind::Navigation))
        {
            let (at, limit) = (pending.at, Duration::from_millis(150));
            while !self.signals.changed_since(at) && at.elapsed() < limit {
                self.signals
                    .wait_after(self.signals.count(), limit.saturating_sub(at.elapsed()));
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
        if let Some(popup) = self
            .open_popup(element.as_ref(), focus.as_ref())
            .filter(|_| !text.trim().is_empty())
        {
            return Err(keys_choose(&popup));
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
                '×' if !into_text => '*',
                '÷' if !into_text => '/',
                '\u{2212}' if !into_text => '-',
                other => other,
            })
            .collect();
        at = Instant::now();
        self.keys(pid, &keys, into_text, &permit)?;
        self.pending = Some(Pending {
            event: Some(self.input.posted),
            ..Pending::new(Kind::Typing, at)
        });
        if let Some(before) = before {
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
        Some(outline::render(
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
        let (snapshot, index) = loop {
            let found = self.locate(selector, Purpose::Type)?;
            if !self.gave_way()? {
                break found;
            }
        };
        let (node, element) = (&snapshot.nodes[index], &snapshot.elements[index]);
        if node.is_secure() {
            return Err(Stop::for_person(PASSWORD));
        }
        let on_page = snapshot.page_of(index).is_some();
        if node.is("AXPopUpButton") {
            if !on_page {
                return Err(self.stop_near(
                    &snapshot,
                    "a popup takes no text: click it, then click the option".into(),
                ));
            }
            self.check_choice(&snapshot.nodes, index, text.trim(), &selector.name)?;
            let Answer::Go(permit) =
                self.permit(gate, self.reach(Act::Type, &snapshot.nodes, index))?
            else {
                return self.fill(selector, text, gate);
            };
            return self.choose(&snapshot, index, text.trim(), &permit);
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
        let _ = element.set_flag("AXFocused", true, &permit);
        let value = || {
            element
                .get("AXValue")
                .ok()
                .and_then(|raw| raw.text())
                .map(|now| tree::clean(&now))
        };
        let before = value();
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
            ..Pending::new(Kind::Typing, at)
        });
        Ok(Outcome::Done)
    }

    /// Sets the popup of a page to the option with this text. The keys do it without opening the
    /// menu, which would cover the person's screen: a popup with the keyboard goes to the option
    /// that starts with what is typed.
    fn choose(
        &mut self,
        snapshot: &Arc<Snapshot>,
        index: usize,
        wanted: &str,
        permit: &Permit,
    ) -> Result<Outcome, Stop> {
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
            element.set_flag("AXFocused", true, permit).map_err(|_| {
                self.stop_near(snapshot, "the popup does not take the keyboard".into())
            })?;
            let pid = self.take_keyboard()?;
            self.round_trips();
            self.keys(pid, wanted, false, permit)?;
            let event = self.input.posted;
            self.wait_until_taken(event);
            while !shows(wanted) {
                if at.elapsed() > Duration::from_millis(1200) {
                    let now = element
                        .get("AXValue")
                        .ok()
                        .and_then(|raw| raw.text())
                        .unwrap_or_default();
                    let reason = format!(
                        "the popup has no option that starts with {wanted:?}; it shows {now:?}. Click the popup and read to see its options"
                    );
                    return Err(self.stop_near(snapshot, reason));
                }
                self.signals
                    .wait_after(self.signals.count(), Duration::from_millis(10));
            }
        }
        self.pending = Some(Pending {
            before: Some(snapshot.clone()),
            ..Pending::new(Kind::Change, at)
        });
        Ok(Outcome::Done)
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
        guard::value_withheld(&said, &entry).map_or(Ok(()), |reason| Err(Stop::not_given(reason)))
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
            if let Some(part) = later.find(|part| !guard::given(&said, part, &self.reads)) {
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
        guard::value_withheld(&said, &entry).map_or(Ok(()), |reason| Err(Stop::not_given(reason)))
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

    /// Stops a press that commits what the goal does not ask for. Only a control that says what it
    /// does in a few words is held to them: a row or a link that quotes a whole message is content.
    fn check_press(&self, snapshot: &Snapshot, index: usize) -> Result<(), Stop> {
        let Some(goal) = &self.goal else {
            return Ok(());
        };
        let nodes = &snapshot.nodes;
        let node = &nodes[index];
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
        if extra && node.value_text().as_deref() == Some("off") {
            let said = self.said().unwrap_or_default();
            return guard::extra_withheld(&said, &says, &role_word(node))
                .map_or(Ok(()), |reason| Err(Stop::not_given(reason)));
        }
        if chooses || !button && says.chars().count() > 24 {
            return Ok(());
        }
        // A password that the goal gives stays untyped, so the form is not as the person described
        // it, and sending it is theirs to do.
        let form = snapshot
            .dialog_of(index)
            .or_else(|| snapshot.page_of(index));
        let leaves_out =
            |form: usize| (form..index).any(|at| nodes[at].is_secure() && nodes[at].enabled);
        if node.is("AXButton") && guard::mentions_password(goal) && form.is_some_and(leaves_out) {
            let reason = "the request gives a password for the form that this button sends, and passwords are not typed for the person: they must enter it and press the button";
            return Err(Stop::for_person(format!("button {says:?}: {reason}")));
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
        guard::press_withheld(goal, &press).map_or(Ok(()), |reason| {
            Err(Stop::for_person(format!(
                "{} {says:?}: {reason}",
                role_word(node)
            )))
        })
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
                    let chosen = Reach {
                        role: "AXMenuItem".into(),
                        name: item.title.clone(),
                        ..Reach::app(Act::Click, &self.app_name())
                    };
                    let Answer::Go(permit) = self.permit(gate, chosen)? else {
                        continue;
                    };
                    let at = Instant::now();
                    match item.element.perform("AXPress", &permit) {
                        Ok(()) | Err(AxFailure::NoAnswer) => {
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
                    return Err(Stop::near(reason, missing.siblings));
                }
                _ => {}
            }
            self.wait_for_news(seen, None);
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
        let (window, frame) = (snapshot.nodes[0].frame, snapshot.nodes[index].frame);
        let point = if contains(&window, center(&frame)) {
            center(&frame)
        } else {
            center(&window)
        };
        let number = input::window_number(&snapshot.elements[0])
            .ok_or_else(|| Stop::new("the window cannot be scrolled"))?;
        let pid = self.target()?.app.pid;
        // About four lines of text for each step, as one notch of a mouse wheel gives.
        const STEP: i32 = 80;
        let (down, right) = match direction {
            Direction::Down => (STEP, 0),
            Direction::Up => (-STEP, 0),
            Direction::Right => (0, STEP),
            Direction::Left => (0, -STEP),
        };
        let at = Instant::now();
        for _ in 0..amount.min(200) {
            self.input
                .scroll(pid, point, number, window, down, right, &permit);
        }
        self.pending = Some(Pending {
            before: Some(snapshot),
            event: Some(self.input.posted),
            ..Pending::new(Kind::Change, at)
        });
        Ok(Outcome::Done)
    }

    fn read(&mut self, selector: &Selector) -> Result<Outcome, Stop> {
        loop {
            let seen = self.signals.count();
            let (snapshot, index) = self.locate(selector, Purpose::Read)?;
            if snapshot.nodes[index].is_secure() {
                return Err(Stop::new(
                    "that is a password field, and passwords are not read",
                ));
            }
            let value = tree::read_value(&snapshot.nodes, index);
            let Some(pending) = &self.pending else {
                return Ok(Outcome::Value(value));
            };
            // The value from before the action must never pass as its result. It is reported only
            // when the action has had ample time and has changed nothing.
            let due = pending.at.elapsed() >= pending.limit()
                || self.is_fresh(pending, &snapshot, index, &value);
            if due && self.holds(&snapshot.elements[index], &value) {
                self.pending = None;
                return Ok(Outcome::Value(value));
            }
            if !due {
                self.wait_for_news(seen, Some(&snapshot));
            }
        }
    }

    fn read_window(&mut self) -> Result<Outcome, Stop> {
        self.catch_up();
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
                    outline::render(&self.app_name(), &snapshot.nodes, room_for(snapshot))
                })
                .unwrap_or_default();
            if settled && (self.pending.is_none() || text == last) {
                self.pending = None;
                return Ok(Outcome::Outline(text));
            }
            last = text;
            self.wait_for_news(seen, snapshot.as_deref());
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
        loop {
            let seen = self.signals.count();
            let late = Instant::now() >= deadline;
            let snapshot = match self.snapshot(false, COPY)? {
                Some(visible) if visible.partial && !select::shows(&visible.nodes, text) => {
                    self.snapshot(true, COPY)?
                }
                other => other,
            };
            match &snapshot {
                Some(snapshot) if select::shows(&snapshot.nodes, text) => return Ok(Outcome::Done),
                Some(snapshot) if late => {
                    return Err(self.stop_near(
                        snapshot,
                        format!("{text:?} did not appear in {} ms", limit.as_millis()),
                    ));
                }
                None if late => {
                    return Err(Stop::new(format!("{} has no window", self.app_name())));
                }
                _ => {}
            }
            self.wait_for_news(seen, snapshot.as_deref());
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
        if !command.is_read_only() {
            self.before_acting(command)?;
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
            } => return self.read(target),
            Command::Read { target: None } => return self.read_window(),
            Command::Wait { text, timeout_ms } => {
                return self.wait(text, timeout_ms.map_or(PATIENCE, Duration::from_millis));
            }
            Command::Open { .. } | Command::Say { .. } => return Ok(Outcome::Done),
        };
        self.acted = Some(Instant::now());
        outcome
    }
}

impl Desktop for MacDesktop {
    fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
        self.held = None;
        self.host.forget();
        let result = self.execute(command, gate);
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
            match stop.for_person {
                true => Outcome::Withheld {
                    reason: stop.reason,
                },
                false => Outcome::Failed {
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
        outcome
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
            let only = match &running[..] {
                [only] => Some(only),
                _ => None,
            };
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
            let window = window.ok().flatten();
            let limits = window.as_ref().map_or(&OUTLINE, |window| room_for(window));
            parts.push(outline::render(
                &name,
                window.as_ref().map_or(&[], |window| &window.nodes),
                limits,
            ));
            // An app brings its menus up to date about half a second after a change in it.
            let current = self.acted.is_none_or(|at| at.elapsed() > MENU_LAG);
            if let Some(target) = self
                .target
                .as_ref()
                .filter(|target| is_named && current && target.app.name == name)
            {
                let menus = menu::list(&target.element);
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
                    outline::render(&self.app_name(), &snapshot.nodes, room_for(&snapshot));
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

    fn checks_clicks(&self) -> bool {
        true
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

    fn name_of(&mut self, text: &str, goal: &str) -> Result<Selector, String> {
        self.catch_up();
        let snapshot = self.snapshot(false, COPY).map_err(|stop| stop.reason)?;
        let snapshot = snapshot.ok_or_else(|| format!("{} has no window", self.app_name()))?;
        bind::name_of(&snapshot.nodes, text, goal)
    }

    fn prepare(&mut self, goal: &str, gate: &mut Gate) -> Option<String> {
        self.goal = Some(goal.to_owned());
        self.reads.clear();
        self.not_given = 0;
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
        // Events still on their way are lost when the process that posted them exits.
        if let Some(event) = self.pending.as_ref().and_then(|pending| pending.event) {
            self.wait_until_taken(event);
        }
    }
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
    let before = nodes[..index]
        .iter()
        .rev()
        .take(4)
        .find(|node| !wraps(node))
        .filter(|before| before.is("AXStaticText") && node.name().is_empty());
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

/// Why keys must not move the choice of a popup whose value the person must give: which option
/// they lead to is known only afterwards.
fn keys_choose(popup: &str) -> Stop {
    Stop::new(format!(
        "keys would choose an option of the popup {popup:?} that the goal may not give: name the option with type popup {popup:?} \"...\""
    ))
}

/// Whether a window is a sheet or a dialog, which lies over the window a script works in.
fn is_over(window: &Element) -> bool {
    let text = |attribute: &str| {
        window
            .get(attribute)
            .ok()
            .and_then(|raw| raw.text())
            .unwrap_or_default()
    };
    text("AXRole") == "AXSheet"
        || matches!(text("AXSubrole").as_str(), "AXDialog" | "AXSystemDialog")
}

/// A time as a person says it.
fn seconds(time: Duration) -> String {
    format!("{:.1} seconds", time.as_secs_f64())
}

fn running_line(apps: &[App]) -> String {
    let mut names: Vec<&str> = apps.iter().map(|app| app.name.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    format!("open apps: {}", names.join(", "))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn node(role: &str, title: &str, value: &str) -> Node {
        Node {
            role: role.into(),
            title: title.into(),
            value: (!value.is_empty()).then(|| tree::Value::Text(value.into())),
            ..Node::default()
        }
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
    }
}
