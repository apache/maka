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

//! What the script runner needs from a desktop. `macos` implements it for real apps; `fake`
//! implements it for tests of everything above it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::script::{Command, Selector};

/// The result of one command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The command ran. Nothing to report.
    Done,
    /// `read "Name"`: the value of the element.
    Value(String),
    /// `read`: an outline of the target window.
    Outline(String),
    /// The command did not run, or its target never appeared. `reason` is one short sentence for
    /// the model. `nearby` lists what was on the screen instead, so the model can correct itself
    /// without another look.
    Failed { reason: String, nearby: String },
    /// The command must not run on a model's word: it would commit what the person did not ask
    /// for, or it needs what only the person may give, such as a password. The goal ends here.
    Withheld { reason: String },
    /// The command would commit what the person's own words rule out, as a payment for "do not
    /// pay". It did not run. What the goal asks for may be done all the same, so the script may
    /// still look, read and answer; no later line of it acts.
    RuledOut { reason: String },
}

/// A check that only the person can pass and that stands in the way now: a CAPTCHA, a slider, a
/// page that asks whether one is human. A desktop does nothing to it and nothing behind it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wall {
    /// What the window calls it.
    pub what: String,
    pub app: String,
    /// The tab or window that shows it; empty when it has no name.
    pub tab: String,
}

impl Wall {
    /// Where it is, as one says it to the person.
    pub fn place(&self) -> String {
        if self.tab.is_empty() {
            self.app.clone()
        } else {
            format!("{}, in the tab {:?}", self.app, self.tab)
        }
    }
}

/// What a command is about to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Start an app that is not running.
    Open,
    /// Press a control, or choose a menu item.
    Click,
    /// Put text into a control.
    Type,
    /// Put text into a control and send it with Return.
    Submit,
    /// Press a key or chord.
    Key,
    Scroll,
}

impl Act {
    /// What a line that puts `text` into a control does. A Return sends what the control holds,
    /// unless the control keeps it as a line break. Only a text area of an app itself is known to
    /// keep it: a text area of a page, as in a chat, may send on Return.
    pub fn of_text(text: &str, text_area: bool, in_page: impl FnOnce() -> bool) -> Self {
        if text.contains('\n') && !(text_area && !in_page()) {
            Self::Submit
        } else {
            Self::Type
        }
    }
}

/// The control that a command reaches, as the app reports it. The words of the line may name
/// anything; this is what the desktop found and is about to act on.
#[derive(Clone, Debug, PartialEq)]
pub struct Reach {
    pub act: Act,
    /// The app the control is in, by its bundle's file name.
    pub app: String,
    /// The control's own role, such as `AXButton`. Empty when the app names no control: an app
    /// about to start, or keys for a window in which nothing has the keyboard.
    pub role: String,
    pub name: String,
    /// The control is a password field.
    pub secure: bool,
    /// The key or chord of `Act::Key`.
    pub keys: String,
    /// The middle of the control, in the screen's points.
    pub at: Option<(f64, f64)>,
}

impl Reach {
    /// An act that goes to an app and to no one control of it.
    pub fn app(act: Act, app: &str) -> Self {
        Self {
            act,
            app: app.to_owned(),
            role: String::new(),
            name: String::new(),
            secure: false,
            keys: String::new(),
            at: None,
        }
    }
}

/// A host's say on what a command reaches. A reason withholds the command, and the goal ends
/// there.
pub type Gate<'a> = dyn FnMut(&Reach) -> Option<String> + 'a;

/// A host's answer to whether it has stopped the goal. A desktop may ask at any moment.
pub type Stopped = Arc<dyn Fn() -> bool + Send + Sync>;

/// The host's yes to one act. A desktop moves no control, posts no event and starts no app
/// without one, and only a question to the gate makes one.
#[derive(Clone)]
pub struct Permit(());

impl Permit {
    /// Asks about an app that is about to start. No control can change while the host decides.
    pub fn to_open(gate: &mut Gate, app: &str) -> Result<Self, String> {
        gate(&Reach::app(Act::Open, app)).map_or(Ok(Self(())), Err)
    }

    #[cfg(test)]
    pub fn for_test() -> Self {
        Self(())
    }
}

/// The gate's answer about a control.
pub enum Answer {
    Go(Permit),
    /// The host said yes, but took so long that the window may show something else by now. The
    /// desktop finds the control again and asks about what is there then.
    Late,
}

/// A host that decides within this time decides about the window as the desktop saw it: a
/// desktop needs about as long to find a control.
const PROMPT: Duration = Duration::from_millis(50);

/// What the host has allowed for the line in hand. One answer holds for the line: when the app
/// changes under it and it finds the same control again, the host is not asked twice.
#[derive(Default)]
pub struct Allowed(Option<Reach>);

impl Allowed {
    pub fn ask(&mut self, gate: &mut Gate, reach: Reach) -> Result<Answer, String> {
        if self.0.as_ref() == Some(&reach) {
            return Ok(Answer::Go(Permit(())));
        }
        let asked = Instant::now();
        if let Some(reason) = gate(&reach) {
            return Err(reason);
        }
        let prompt = asked.elapsed() <= PROMPT;
        self.0 = Some(reach);
        Ok(if prompt {
            Answer::Go(Permit(()))
        } else {
            Answer::Late
        })
    }

    /// The next line is asked about anew.
    pub fn forget(&mut self) {
        self.0 = None;
    }
}

pub trait Desktop {
    /// Runs one command to its end. That includes waiting for the element it names, and, for a
    /// read, waiting until the app has finished with the commands before it. `Command::Say` never
    /// reaches a desktop.
    ///
    /// A desktop asks `gate` each time it is about to change something, once it knows the control
    /// that the command reaches and before it acts on it. A reason from the gate makes the
    /// outcome `Withheld`, with nothing done.
    fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome;

    /// Runs before a script answers or ends: a desktop that put off a step of a line, such as
    /// the choice of a window, takes it now.
    fn settle(&mut self) {}

    /// Pictures that go with what the model is told next, as JPEG files: of the window when it
    /// draws itself and tells nothing, or of each screen that the last line read of it. With
    /// them goes whether the window shows the same as when they were last asked for.
    fn pictures(&mut self) -> (Vec<Vec<u8>>, bool) {
        (Vec::new(), false)
    }

    /// Whether only a picture shows what the last lines did.
    fn only_a_picture_shows(&mut self) -> bool {
        false
    }

    /// What a model should know before it writes the first line for `goal`: the apps that are
    /// open, and an outline of the window the goal most likely concerns. Cheap enough to call
    /// before every model request.
    fn context(&mut self, goal: &str) -> String;

    /// Called once with the goal as soon as it is known, before the model answers. A desktop may
    /// start work that the script will very likely need, such as launching an app named in it.
    /// It must not change anything the person could lose, and it asks `gate` as `run` does. A
    /// reason from the gate comes back, and the goal ends before its first line.
    fn prepare(&mut self, _goal: &str, _gate: &mut Gate) -> Option<String> {
        None
    }

    /// The app that `goal` asks to be opened, under the name that the goal and `open` know it by,
    /// when it asks for nothing more. Such a goal is reached without a model.
    fn only_opens(&mut self, _goal: &str) -> Option<String> {
        None
    }

    /// A sheet or dialog that is in front once the app has finished with the commands so far: an
    /// outline of it. A script that ends while one is up may not have done what it says.
    fn obstacle(&mut self) -> Option<String> {
        None
    }

    /// A dialog inside the window that was not there when the goal began and that is open now,
    /// once the app has finished with the commands so far: an outline of it. An answer that says
    /// the goal is done while such a dialog waits for its own answer may say what has not happened.
    fn open_dialog(&mut self) -> Option<String> {
        None
    }

    /// A path that this answer gives, that only a line of a script has ever written, and where
    /// this computer has nothing: no one but the model told of it.
    fn untrue_path(&mut self, _answer: &str) -> Option<String> {
        None
    }

    /// The window as it is now, when the last command pressed a control, or typed into one whose
    /// value cannot be read, and nothing showed an effect once the app had its time: no element
    /// came, went or changed. `None` when an effect was seen, and when the last command was of
    /// another kind. An answer that says the command did its work is then held back once.
    fn unseen(&mut self) -> Option<String> {
        None
    }

    /// The cells of the row that the last read took, when it took a row. A line that types such
    /// a read types every cell.
    fn cells_of_read(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// For a goal that asks for every thing of a kind: the rows that the lists of the window still
    /// show, in view or out of it, that say the word of the goal which every row that the lines
    /// gave a command for says, and that the lines did not choose. An answer is then held back
    /// once. The first text is that word. Nothing for any other goal, at no cost.
    fn left_of_every(&mut self, _goal: &str) -> Option<(String, Vec<String>)> {
        None
    }

    /// A window of the app that `goal` names, when lines ran for the goal and none of them ran in
    /// a window that the goal names: what the goal asks for there has not happened. An answer is
    /// then held back once.
    fn left_out(&mut self, _goal: &str) -> Option<String> {
        None
    }

    /// The rows of lists that the lines chose and then gave a command for, and that the window
    /// still shows once the app has had its time, each by what its cells say. Each is told once.
    /// An answer that says such a row was deleted is held back: the command did something else.
    fn kept(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// The check that only the person can pass, if the window shows one now. A command that would
    /// act on it or behind it fails and does nothing.
    fn wall(&mut self) -> Option<Wall> {
        None
    }

    /// Lets this much time pass while the goal waits for the person.
    fn pause(&mut self, time: Duration) {
        std::thread::sleep(time);
    }

    /// Lets this much time pass before the model, which had no room for a request, is asked again.
    fn wait_for_model(&mut self, time: Duration) {
        self.pause(time);
    }

    /// Whether this desktop itself withholds a click that commits what the goal does not ask for.
    /// It knows the control that a click reaches; the words of the line may name anything.
    fn checks_clicks(&self) -> bool {
        false
    }

    /// Texts that name the person or the machine. They are kept from the model.
    fn personal(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// How long the command that just ran waited for the person, who was using the app it acts
    /// in. A desktop gives way to the person instead of acting while they do.
    fn held(&mut self) -> Option<Duration> {
        None
    }

    /// Why no further line may run, when the command that just ran found such a reason: one that
    /// no other line can mend, such as the person who keeps using the app, or the app that quit.
    fn halted(&mut self) -> Option<String> {
        None
    }

    /// The app that the lines of the script act in now, as `open` names it, when the script can
    /// have meant no other: the one app that this desktop has shown or worked in for the goal.
    fn app(&mut self) -> Option<String> {
        None
    }

    /// The app and the window that commands act in now, by the name that the person knows the app
    /// by and the number that the system gives the window. For a host that shows them.
    fn place(&mut self) -> Option<(String, Option<u32>)> {
        None
    }

    /// How a `read` line can name the one element of the window that shows `text` as what is so
    /// now, by a name that stays when the text changes: the element's own name, or the caption
    /// beside it. The words of `goal` tell apart several elements that show the same text. `Err`
    /// says why there is no such name; a recipe then cannot report the text anew.
    fn name_of(&mut self, _text: &str, _goal: &str) -> Result<Selector, String> {
        Err("this desktop gives no names to what it shows".into())
    }

    /// Gives the desktop a question to ask between the keys of a long text: `true` says that the
    /// host has stopped the goal, and no further key may go out. It holds until `rest`.
    fn heed(&mut self, _stopped: Stopped) {}

    /// The goal or the script is over. A desktop gives up what it held for it.
    fn rest(&mut self) {}
}

/// The figures in `text`, as byte ranges: digits, with the points, commas and colons between them,
/// so that a version, a price and a time of day are each one figure.
pub fn figures(text: &str) -> Vec<std::ops::Range<usize>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_digit()
                || matches!(bytes[i], b'.' | b',' | b':')
                    && bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            i += 1;
        }
        out.push(start..i);
    }
    out
}

/// A text as a script line holds it.

/// Whether a read that gives `value` reports `text`: it is the text, or the text is a number and
/// the only number in it, as 26.6.2 is in "Version 26.6.2" and 3 in "3 unread".
pub fn stands_for(value: &str, text: &str) -> bool {
    let value = value.trim();
    let only = |text: &str| match &figures(text)[..] {
        [only] => Some(text[only.clone()].to_owned()),
        _ => None,
    };
    value == text
        || only(text).is_some_and(|figure| {
            figure == text && only(value).is_some_and(|other| other == figure)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_return_sends_unless_a_text_area_of_an_app_itself_keeps_it() {
        assert_eq!(Act::of_text("hello", false, || true), Act::Type);
        assert_eq!(Act::of_text("one\ntwo", true, || false), Act::Type);
        // A chat box of a page or an Electron app is a text area, and Return sends its message.
        assert_eq!(Act::of_text("one\ntwo", true, || true), Act::Submit);
        assert_eq!(Act::of_text("hello\n", false, || false), Act::Submit);
    }

    fn button(name: &str) -> Reach {
        Reach {
            role: "AXButton".into(),
            name: name.into(),
            ..Reach::app(Act::Click, "Notes")
        }
    }

    #[test]
    fn the_host_is_asked_once_about_a_control_and_a_no_is_no_permit() {
        let mut asked = Vec::new();
        let mut gate = |reach: &Reach| {
            asked.push(reach.name.clone());
            (reach.name == "Delete").then(|| "not this".to_owned())
        };
        let mut allowed = Allowed::default();
        assert!(matches!(
            allowed.ask(&mut gate, button("OK")),
            Ok(Answer::Go(_))
        ));
        assert!(matches!(
            allowed.ask(&mut gate, button("OK")),
            Ok(Answer::Go(_))
        ));
        assert!(
            matches!(allowed.ask(&mut gate, button("Delete")), Err(reason) if reason == "not this")
        );
        // What was refused is not remembered as allowed, and the next line is asked about anew.
        assert!(allowed.ask(&mut gate, button("Delete")).is_err());
        allowed.forget();
        assert!(matches!(
            allowed.ask(&mut gate, button("OK")),
            Ok(Answer::Go(_))
        ));
        assert!(Permit::to_open(&mut gate, "Notes").is_ok());
        assert!(Permit::to_open(&mut |_| Some("no".into()), "Notes").is_err());
        assert_eq!(asked, ["OK", "Delete", "Delete", "OK", ""]);
    }

    #[test]
    fn after_a_slow_yes_the_control_is_found_again_and_another_control_is_asked_about() {
        let mut asked = 0;
        let mut gate = |_: &Reach| {
            asked += 1;
            std::thread::sleep(PROMPT + Duration::from_millis(20));
            None
        };
        let mut allowed = Allowed::default();
        assert!(matches!(
            allowed.ask(&mut gate, button("OK")),
            Ok(Answer::Late)
        ));
        // The same control is there still: it may be pressed, and the host is not asked again.
        assert!(matches!(
            allowed.ask(&mut gate, button("OK")),
            Ok(Answer::Go(_))
        ));
        // Another control took its place while the host decided: no permit without a new answer.
        assert!(matches!(
            allowed.ask(&mut gate, button("Delete All")),
            Ok(Answer::Late)
        ));
        assert_eq!(asked, 2);
    }

    #[test]
    fn a_value_stands_for_a_text_that_it_is_or_whose_one_number_it_holds() {
        assert!(
            stands_for(" Version26.6.2", "26.6.2")
                && stands_for("3 unread", "3")
                && stands_for("Auto", "Auto")
        );
        assert!(
            !stands_for("Version26.6.2", "26.6")
                && !stands_for("3 of 26", "3")
                && !stands_for("An Auto", "Auto")
        );
    }
}
