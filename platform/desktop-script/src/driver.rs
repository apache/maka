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

//! Takes a goal to its answer: asks the model for a script and runs each line while the model
//! writes the next.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::desktop::{Desktop, Gate, Wall};
use crate::guard;
use crate::model::{Message, Model, ModelError, Role};
use crate::presence;
use crate::prompt;
use crate::runner::{Runner, Step};
use crate::script::{Command, LineSplitter, parse_line};

/// How long the driver waits before each new request to a server that had no room for the last.
const BUSY_PAUSES: [Duration; 6] = [
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(8),
    Duration::from_secs(15),
    Duration::from_secs(30),
    Duration::from_secs(30),
];

const MAX_ROUNDS: usize = 10;
/// Whether a line is to change what its window shows.
fn shows_in_a_picture(line: &str) -> bool {
    matches!(
        parse_line(line).ok().flatten(),
        Some(
            Command::Click { .. }
                | Command::Type { .. }
                | Command::Key { .. }
                | Command::Menu { .. }
        )
    )
}

/// What the model is told when its lines changed next to nothing in the picture.
const NO_EFFECT: &str = "The picture shows the window as it was before your lines: what you pressed did nothing, or it is not what you took it for. Do not press the same place again: another place or another way, or stop.";
/// Why an answer waits that was written before the picture of what the lines did.
const UNSEEN_PICTURE: &str = "only a picture shows what your lines did, and this answer was written before it. This is the window now. When it shows that the goal is done, write the say line; when it does not, go on from what it shows, and do not do again what is done";
/// Stands in the model's view for a text that names the person or the machine.
const HIDDEN: &str = "(hidden)";

static WALL_PATIENCE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Sets how long a goal waits for the person at a check that only they can pass.
pub fn set_wall_patience(time: Duration) {
    WALL_PATIENCE_MS.store(
        time.as_millis() as u64,
        std::sync::atomic::Ordering::Relaxed,
    );
}

fn wall_patience() -> Duration {
    match WALL_PATIENCE_MS.load(std::sync::atomic::Ordering::Relaxed) {
        0 => presence::WALL_PATIENCE,
        ms => Duration::from_millis(ms),
    }
}

/// A wait for the person at a check that only they can pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handed {
    pub wall: Wall,
    /// The lines that had run when the goal met it.
    pub after: usize,
    pub waited: Duration,
    /// The person passed it, and the goal went on.
    pub passed: bool,
}

#[derive(Debug)]
pub enum GaveUp {
    /// The app showed a check that only the person can pass, and it was still there when the wait
    /// for the person ended. Nothing was done to it. `ran` are the lines that ran before it.
    Verification {
        wall: Wall,
        waited: Duration,
        ran: Vec<String>,
    },
    /// The goal was not done after the last round.
    OutOfRounds,
    Model(ModelError),
    /// The model server had no room for a request, also after every pause. `ran` are the lines that
    /// ran before it.
    Busy {
        error: ModelError,
        ran: Vec<String>,
    },
    /// A line would have committed something that the person did not ask for.
    Withheld {
        line: String,
        reason: String,
    },
    /// The script itself said that the goal is not done, and why. `ran` are the lines that ran.
    Declined {
        reason: String,
        ran: Vec<String>,
    },
    /// The desktop found a reason at `line` why no further line may run. `ran` are the lines
    /// that ran before it.
    Stopped {
        line: String,
        reason: String,
        ran: Vec<String>,
    },
}

impl std::fmt::Display for GaveUp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OutOfRounds => write!(f, "gave up after {MAX_ROUNDS} rounds without an answer"),
            Self::Verification { wall, waited, ran } => {
                let before = if ran.is_empty() {
                    "Nothing ran.".to_owned()
                } else {
                    format!("{} lines ran before it ({}).", ran.len(), ran.join("; "))
                };
                write!(
                    f,
                    "stopped at a check that only you can pass: {} shows {:?}. It was still there after {} seconds, and nothing was done to it. {before}",
                    wall.place(),
                    wall.what,
                    waited.as_secs()
                )
            }
            Self::Model(error) => write!(f, "gave up: {error}"),
            Self::Busy { error, ran } => {
                write!(
                    f,
                    "the model server is busy, and still was after {} seconds. That passes by itself: nothing is wrong with this tool or with the apps. ",
                    BUSY_PAUSES.iter().sum::<Duration>().as_secs()
                )?;
                match ran.is_empty() {
                    true => write!(
                        f,
                        "Nothing ran. Call it again in a minute with the same goal."
                    )?,
                    false => write!(
                        f,
                        "{} lines ran before it ({}). Call it again in a minute, and only for what is still to do.",
                        ran.len(),
                        ran.join("; ")
                    )?,
                }
                write!(f, " ({error})")
            }
            Self::Declined { reason, ran } if ran.is_empty() => {
                write!(f, "stopped, the goal is not done: {reason}")
            }
            Self::Declined { reason, ran } => write!(
                f,
                "stopped, the goal is not done: {reason} {} lines ran ({}).",
                ran.len(),
                ran.join("; ")
            ),
            Self::Withheld { line, reason } if line.is_empty() => {
                write!(f, "stopped before the first line: {reason}")
            }
            Self::Withheld { line, reason } => write!(f, "stopped before `{line}`: {reason}"),
            Self::Stopped { line, reason, ran } if ran.is_empty() => {
                write!(f, "stopped at `{line}`: {reason}. Nothing ran.")
            }
            Self::Stopped { line, reason, ran } => {
                let count = if ran.len() == 1 {
                    "1 line".to_owned()
                } else {
                    format!("{} lines", ran.len())
                };
                write!(
                    f,
                    "stopped at `{line}`: {reason}. {count} ran before it ({}); nothing else ran.",
                    ran.join("; ")
                )
            }
        }
    }
}

impl std::error::Error for GaveUp {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::OutOfRounds
            | Self::Withheld { .. }
            | Self::Declined { .. }
            | Self::Stopped { .. }
            | Self::Verification { .. } => None,
            Self::Model(error) | Self::Busy { error, .. } => Some(error),
        }
    }
}

/// One model call. Times count from the start of the run.
#[derive(Clone, Copy, Debug)]
pub struct Round {
    pub asked: Duration,
    pub first_token: Option<Duration>,
}

#[derive(Clone, Debug)]
pub struct Line {
    /// The model call that wrote it; 0 for a line that came from no model call.
    pub round: usize,
    pub text: String,
    pub step: Step,
    pub arrived: Duration,
    pub started: Duration,
    pub ran_for: Duration,
    /// How much of `ran_for` the line waited for the person, who was using the app.
    pub held: Option<Duration>,
}

#[derive(Debug)]
pub struct Report {
    pub outcome: Result<String, GaveUp>,
    pub rounds: Vec<Round>,
    pub lines: Vec<Line>,
    pub total: Duration,
    /// Trouble that did not stop the run.
    pub warnings: Vec<String>,
    /// The waits for the person at a check that only they can pass.
    pub handed: Vec<Handed>,
}

impl Report {
    /// The lines and what became of them. Outlines are left out, except for one that the run
    /// ended on without an answer.
    pub fn transcript(&self) -> String {
        let mut out = Vec::new();
        for (index, line) in self.lines.iter().enumerate() {
            let is_last = index + 1 == self.lines.len();
            match &line.step {
                Step::Said(_) if self.outcome.is_ok() => {}
                Step::Outline(outline) if is_last => out.push(format!("{}\n{outline}", line.text)),
                Step::Failed { nearby, .. } if is_last && !nearby.is_empty() => {
                    out.push(format!("{}\n{nearby}", status(line)));
                }
                _ => out.push(status(line)),
            }
        }
        out.join("\n")
    }

    pub fn timings(&self) -> Value {
        let ms = |time: Duration| (time.as_secs_f64() * 10_000.0).round() / 10.0;
        let first = self.rounds.first();
        json!({
            "answer": self.outcome.as_ref().ok(),
            "error": self.outcome.as_ref().err().map(ToString::to_string),
            "first_token_ms": first.and_then(|round| Some(ms(round.first_token? - round.asked))),
            "total_ms": ms(self.total),
            "verifications": self.handed.iter().map(|handed| json!({
                "what": handed.wall.what, "app": handed.wall.app, "tab": handed.wall.tab,
                "after_lines": handed.after, "waited_ms": ms(handed.waited), "passed": handed.passed,
            })).collect::<Vec<_>>(),
            "rounds": self.rounds.iter().map(|round| json!({
                "asked_ms": ms(round.asked),
                "first_token_ms": round.first_token.map(|at| ms(at - round.asked)),
            })).collect::<Vec<_>>(),
            "lines": self.lines.iter().map(|line| json!({
                "round": line.round,
                "line": line.text,
                "arrived_ms": ms(line.arrived),
                "started_ms": ms(line.started),
                "ran_ms": ms(line.ran_for),
                "held_ms": line.held.map(ms),
                "failed": match &line.step {
                    Step::Failed { reason, .. } => Some(reason),
                    _ => None,
                },
            })).collect::<Vec<_>>(),
        })
    }
}

/// What the model is told about the numbers of the reads: they go on from reply to reply, and
/// a model that counts from one again in a later reply says the value of an earlier read.
fn next_read(read: usize) -> Option<String> {
    (read > 0).then(|| format!("{read} values were read so far: the next read in your reply becomes {{{}}}, not {{1}}.", read + 1))
}

fn status(line: &Line) -> String {
    let status = match &line.step {
        Step::Read { slot, value } => format!("{} -> {{{slot}}} = {value:?}", line.text),
        Step::Failed { reason, .. } => format!("{} -> failed: {reason}", line.text),
        Step::Outline(_) => format!("{} -> outline", line.text),
        Step::Notice(text) => text.clone(),
        Step::Skipped | Step::Ran | Step::Said(_) => format!("{} -> ran", line.text),
    };
    match (line.held, &line.step) {
        // The reason of a line that waited and then did not run says so itself.
        (Some(held), Step::Ran) => format!(
            "{status}, after it waited {:.1} seconds for the person, who was using the app",
            held.as_secs_f64()
        ),
        _ => status,
    }
}

pub struct Driver<'a> {
    pub(crate) goal: &'a str,
    pub(crate) desktop: &'a mut dyn Desktop,
    pub(crate) runner: Runner,
    start: Instant,
    rounds: Vec<Round>,
    pub(crate) lines: Vec<Line>,
    /// All text from the screen that this run brought up.
    pub(crate) seen: String,
    /// The screen as the model saw it last.
    shown: String,
    pub(crate) warnings: Vec<String>,
    handed: Vec<Handed>,
    /// The screen as it was when the goal began.
    first: Option<String>,
    /// The dialogs that an answer was held back for, each once.
    objected: Vec<String>,
    /// The lines, by their place in `lines`, whose lack of an effect the model was told.
    unseen_told: Vec<usize>,
    /// The model was told once that its answer gives a text of several lines where the goal asks how many.
    count_told: bool,
    /// The model was told once that its line types a whole text where the goal names one line.
    line_told: bool,
    /// The model was told once that its line types a part of the text that the goal gives.
    part_told: bool,
    /// The model was told once that it presses a control without a name after such a press ran.
    blind_told: bool,
    /// The model was told of a window that the goal names and that no line ran in.
    left_out_told: bool,
    /// The model was told of rows that a goal for every thing of a kind may still mean.
    rest_told: bool,
    /// The model was told of a figure in its answer that no line typed.
    figure_told: bool,
    /// The numbers of the reads that took a row of several cells, each with the cells.
    row_reads: Vec<(usize, Vec<String>)>,
    /// The model was told that a line types a whole row.
    row_told: bool,
    pub(crate) withheld: Option<GaveUp>,
    watch: &'a mut dyn FnMut(&Line),
    /// The host's say on what a line reaches: a reason stops the goal before the line acts.
    gate: &'a mut Gate<'a>,
}

/// What the model is told when a sheet or dialog is in front at its answer. A sheet may come from
/// the person or the app and not from the lines, as the one that asks about saving when a
/// window is closed: to agree to it would save, close or delete what nobody asked for.
const OBSTACLE: &str = "the app shows this now, and the goal is not done until it is dealt with. If it asks about something that neither the goal nor your lines asked for, such as closing or saving a document, press its Cancel, which leaves everything as it is, and go on";

/// What the model is told with its last round: a reply that ends in look would end the goal
/// without an answer, also when the work is done. No reply comes after this one, so lines in it
/// could not be checked: it may answer only what the screen already shows.
const LAST_ROUND: &str = "This is your last reply for this goal, and it is one line. If <screen> shows that the goal is reached, write the say line. If it does not show that, write stop with what is done and what is not. Write no other line: nothing could check it.";

impl<'a> Driver<'a> {
    pub fn run(goal: &str, desktop: &mut dyn Desktop, model: &dyn Model) -> Report {
        Driver::watched(goal, desktop, model, &mut |_| {})
    }

    /// Like `run`; `watch` gets each line right after it ran.
    pub fn watched(
        goal: &'a str,
        desktop: &'a mut dyn Desktop,
        model: &dyn Model,
        watch: &'a mut dyn FnMut(&Line),
    ) -> Report {
        Driver::gated(goal, desktop, model, watch, &mut |_| None)
    }

    /// Like `watched`, for a host with a say of its own: the desktop asks `gate` about the control
    /// that a line reaches, after the guard and before the line acts on it.
    pub fn gated(
        goal: &'a str,
        desktop: &'a mut dyn Desktop,
        model: &dyn Model,
        watch: &'a mut dyn FnMut(&Line),
        gate: &'a mut Gate<'a>,
    ) -> Report {
        Driver::start(goal, desktop, watch, gate).finish(model)
    }

    pub(crate) fn start(
        goal: &'a str,
        desktop: &'a mut dyn Desktop,
        watch: &'a mut dyn FnMut(&Line),
        gate: &'a mut Gate<'a>,
    ) -> Self {
        let mut driver = Self {
            watch,
            gate,
            goal,
            desktop,
            runner: Runner::new(),
            start: Instant::now(),
            rounds: Vec::new(),
            lines: Vec::new(),
            seen: String::new(),
            shown: String::new(),
            warnings: Vec::new(),
            handed: Vec::new(),
            first: None,
            objected: Vec::new(),
            unseen_told: Vec::new(),
            count_told: false,
            line_told: false,
            part_told: false,
            blind_told: false,
            left_out_told: false,
            rest_told: false,
            figure_told: false,
            row_reads: Vec::new(),
            row_told: false,
            withheld: None,
        };
        if let Some(reason) = driver.desktop.prepare(goal, driver.gate) {
            driver.withheld = Some(GaveUp::Withheld {
                line: String::new(),
                reason,
            });
        }
        driver
    }

    pub(crate) fn finish(mut self, model: &dyn Model) -> Report {
        if self.opened_all() {
            return self.report(None);
        }
        model.warm();
        let gave_up = self.converse(model).err();
        self.report(gave_up)
    }

    /// Reaches a goal that only asks for an app to be opened, and returns whether it did. A model
    /// that is asked goes on where the goal ends: it pressed the button of a window that asks to
    /// log in, and then quit the app to start it anew.
    pub(crate) fn opened_all(&mut self) -> bool {
        if self.withheld.is_some() {
            return false;
        }
        let Some(app) = self.desktop.only_opens(self.goal) else {
            return false;
        };
        if self.line(&format!("open {app:?}"), 0, Instant::now()) != Step::Ran {
            return false;
        }
        // The app may greet the person with a dialog. It is theirs, and holds no answer back.
        let latin = self.goal.is_ascii();
        let answer = if latin {
            format!("say \"{app} is open.\"")
        } else {
            format!("say \"已打开{app}。\"")
        };
        self.runner.line(self.desktop, &answer, self.gate);
        self.runner.answer().is_some()
    }

    pub(crate) fn converse(&mut self, model: &dyn Model) -> Result<(), GaveUp> {
        if let Some(withheld) = self.withheld.take() {
            return Err(withheld);
        }
        let mut messages = vec![Message {
            role: Role::System,
            content: prompt::system(),
            pictures: Vec::new(),
        }];
        let mut pictures_go = model.takes_pictures();
        let personal = self.desktop.personal();
        let mut reported = 0;
        let mut cut_off = None;
        let mut asked_again = false;
        for round in 1..=MAX_ROUNDS {
            let cut = cut_off.take();
            let mut content = self.message(reported, round, cut, None);
            // The model writes nothing for a window that waits for the person.
            if let Some(wall) = self.yield_to_wall()? {
                content = self.message(reported, round, cut, Some(&wall));
            }
            let content = personal
                .iter()
                .fold(content, |content, text| content.replace(text, HIDDEN));
            // Only the newest pictures show the window as it is.
            for message in &mut messages {
                message.pictures.clear();
            }
            let (pictures, same) = if pictures_go {
                self.desktop.pictures()
            } else {
                (Vec::new(), false)
            };
            let acted = self.lines[reported..]
                .iter()
                .any(|line| shows_in_a_picture(&line.text));
            messages.push(Message {
                role: Role::User,
                content: match same && acted {
                    true => format!("{content}\n\n{NO_EFFECT}"),
                    false => content,
                },
                pictures,
            });
            reported = self.lines.len();
            self.runner.resume();
            let mut asked = self.ask_when_free(model, &messages, round);
            if let (
                Err(ModelError::Status {
                    code: 400..=422, ..
                }),
                Some(last),
            ) = (&asked, messages.last_mut())
                && !last.pictures.is_empty()
            {
                pictures_go = false;
                last.pictures.clear();
                self.rounds.pop();
                self.warnings
                    .push("the model takes no pictures; asked again without them".into());
                asked = self.ask_when_free(model, &messages, round);
            }
            cut_off = match asked {
                Ok(()) => None,
                Err(ModelError::TooLong) => Some("Your reply was too long and was cut off."),
                // The lines that ran stay as they are; the model is told of them, as after a line
                // that failed, and writes only the rest.
                Err(error) if error.may_pass() && !error.is_busy() && !asked_again => {
                    asked_again = true;
                    self.warnings.push(format!(
                        "{error}; asked the model once more, after {} lines had run",
                        self.lines.len()
                    ));
                    Some("Your reply broke off before it was complete.")
                }
                Err(error) if error.is_busy() => {
                    return Err(GaveUp::Busy {
                        error,
                        ran: self.ran(),
                    });
                }
                Err(error) => return Err(GaveUp::Model(error)),
            };
            let written: Vec<&str> = self.lines[reported..]
                .iter()
                .map(|line| line.text.as_str())
                .collect();
            if self.runner.answer().is_some() {
                return Ok(());
            }
            if let Some(withheld) = self.withheld.take() {
                return Err(withheld);
            }
            if !written.is_empty() {
                messages.push(Message {
                    role: Role::Assistant,
                    content: written.join("\n"),
                    pictures: Vec::new(),
                });
            }
        }
        Err(GaveUp::OutOfRounds)
    }

    /// What the model reads before it writes: the goal and the screen at first, later what became
    /// of the lines since `reported`.
    /// Waits for the person while the desktop shows a check that only they can pass, and tells
    /// them so in one line. `Ok(Some)` when they passed it; the goal then goes on by itself.
    fn yield_to_wall(&mut self) -> Result<Option<Wall>, GaveUp> {
        let Some(wall) = self.desktop.wall() else {
            return Ok(None);
        };
        let patience = wall_patience();
        self.notice(format!(
            "{} shows a check that only you can pass ({:?}). Pass it there; the goal then goes on by itself. Waiting up to {} seconds.",
            wall.place(),
            wall.what,
            patience.as_secs()
        ));
        let after = self
            .lines
            .iter()
            .filter(|line| !matches!(line.step, Step::Failed { .. }))
            .count();
        match presence::wait_out(&mut *self.desktop, patience) {
            Ok(waited) => {
                self.notice(format!(
                    "The check is gone after {} seconds: the goal goes on.",
                    waited.as_secs()
                ));
                self.handed.push(Handed {
                    wall: wall.clone(),
                    after,
                    waited,
                    passed: true,
                });
                Ok(Some(wall))
            }
            Err(waited) => {
                self.handed.push(Handed {
                    wall: wall.clone(),
                    after,
                    waited,
                    passed: false,
                });
                let ran = self.ran();
                Err(GaveUp::Verification { wall, waited, ran })
            }
        }
    }

    /// The lines that ran so far.
    fn ran(&self) -> Vec<String> {
        self.lines
            .iter()
            .filter(|line| !matches!(line.step, Step::Failed { .. }))
            .map(|line| line.text.clone())
            .collect()
    }

    /// Tells the person something while the goal runs. It is no line of the script.
    fn notice(&mut self, text: String) {
        let now = self.start.elapsed();
        let line = Line {
            round: 0,
            text: text.clone(),
            step: Step::Notice(text),
            arrived: now,
            started: now,
            ran_for: Duration::ZERO,
            held: None,
        };
        (self.watch)(&line);
    }

    fn message(
        &mut self,
        reported: usize,
        round: usize,
        cut_off: Option<&str>,
        passed: Option<&Wall>,
    ) -> String {
        let mut parts = Vec::new();
        if round == 1 {
            parts.push(format!("Goal: {}", self.goal));
        }
        let lines = &self.lines[reported..];
        let mut screen = match lines.last().map(|line| &line.step) {
            Some(Step::Outline(outline)) => outline.clone(),
            Some(Step::Failed { nearby, .. }) => nearby.clone(),
            _ => String::new(),
        };
        if !lines.is_empty() {
            let statuses: Vec<String> = lines.iter().map(status).collect();
            // A model that is not told so tries the same lines again.
            let acted = lines.iter().any(|line| {
                let command = parse_line(&line.text).ok().flatten();
                !matches!(
                    command,
                    None | Some(
                        Command::Open { .. }
                            | Command::Read { .. }
                            | Command::Gather { .. }
                            | Command::Wait { .. }
                            | Command::Say { .. }
                            | Command::Stop { .. }
                            | Command::Find { .. }
                    )
                )
            });
            let unchanged = matches!(lines.last().map(|line| &line.step), Some(Step::Outline(outline)) if acted && self.shown.contains(outline.trim()));
            let blind = lines.iter().any(|line| {
                matches!(line.step, Step::Ran)
                    && parse_line(&line.text)
                        .ok()
                        .flatten()
                        .is_some_and(|command| presses_by_number(&command))
            });
            let advice = advice_after(unchanged, blind);
            let numbering = next_read(self.runner.reads().len())
                .map(|note| format!("\n{note}"))
                .unwrap_or_default();
            parts.push(format!(
                "What became of the lines so far:\n{}{numbering}\n{advice}",
                statuses.join("\n")
            ));
        }
        let has_lines = !lines.is_empty();
        if let Some(wall) = passed {
            parts.push(format!(
                "A check that only the person can pass ({:?}) was in the way. The person has passed it. A line that failed because of it did not run: write it again if the goal still needs it. This is the window now.",
                wall.what
            ));
            screen.clear();
        }
        if screen.trim().is_empty() {
            screen = self.desktop.context(self.goal);
            self.see(&screen);
            self.first.get_or_insert_with(|| screen.clone());
        }
        parts.push(prompt::screen(&screen));
        self.shown = screen;
        if let Some(cut_off) = cut_off {
            parts.push(cut_off.into());
        }
        if round == 1 && !has_lines {
            // After a long screen a model that is not asked again for the script may answer with
            // the markup of a tool call, which is no line. The goal is not said again here: a
            // model that read it twice typed the full stop of its sentence into a field.
            if guard::names_a_line(self.goal) {
                parts.push(prompt::ONE_LINE.to_owned());
            }
            parts.push("Write the script for this goal now.".to_owned());
        }
        if round == MAX_ROUNDS {
            parts.push(LAST_ROUND.into());
        }
        if round > 1 || has_lines {
            parts.push(format!(
                "The goal is not done: {}\nWrite only the lines that are still needed, and say at their end, in this reply: the next value you read is {{{}}}. Do not repeat lines that ran.",
                self.goal,
                self.runner.reads().len() + 1
            ));
        }
        parts.join("\n\n")
    }

    /// Asks again after a pause when the server had no room for the request and wrote nothing.
    fn ask_when_free(
        &mut self,
        model: &dyn Model,
        messages: &[Message],
        round: usize,
    ) -> Result<(), ModelError> {
        for pause in BUSY_PAUSES {
            match self.ask(model, messages, round) {
                Err(error)
                    if error.is_busy()
                        && self
                            .rounds
                            .last()
                            .is_some_and(|round| round.first_token.is_none()) =>
                {
                    self.rounds.pop();
                    self.warnings
                        .push(format!("{error}; asked again after {} s", pause.as_secs()));
                    self.desktop.wait_for_model(pause);
                }
                result => return result,
            }
        }
        self.ask(model, messages, round)
    }

    /// Runs the lines of one reply as they arrive. Stops reading at the answer, at a failed line and
    /// at an outline, because the model wrote what follows without having seen it.
    fn ask(
        &mut self,
        model: &dyn Model,
        messages: &[Message],
        round: usize,
    ) -> Result<(), ModelError> {
        let asked = Instant::now();
        self.rounds.push(Round {
            asked: asked - self.start,
            first_token: None,
        });
        let mut splitter = LineSplitter::default();
        let mut last_arrival = asked;
        for piece in model.stream(messages) {
            let piece = piece?;
            last_arrival = piece.at;
            self.rounds[round - 1]
                .first_token
                .get_or_insert(piece.at - self.start);
            for line in splitter.push(&piece.text) {
                let step = self.line(&line, round, piece.at);
                if self.runner.is_over() || matches!(step, Step::Outline(_)) {
                    return Ok(());
                }
            }
        }
        if let Some(line) = splitter.finish() {
            self.line(&line, round, last_arrival);
        }
        Ok(())
    }

    pub(crate) fn line(&mut self, text: &str, round: usize, arrived: Instant) -> Step {
        let started = Instant::now();
        let command = parse_line(text)
            .ok()
            .flatten()
            .filter(|_| !self.runner.is_over());
        let checked_below =
            matches!(command, Some(Command::Click { .. })) && self.desktop.checks_clicks();
        let withheld = command
            .as_ref()
            .filter(|_| !checked_below)
            .and_then(|command| guard::withheld(self.goal, command));
        // The goal names one line of a text, and the line types all lines of a read. Told once:
        // the goal may mean the whole text after all.
        let whole = match &command {
            Some(Command::Type { text, .. })
                if !self.line_told && guard::names_a_line(self.goal) =>
            {
                self.runner.whole_text_in(text)
            }
            _ => None,
        };
        // The goal asks how many, and the answer puts a read text of several lines where the
        // number belongs: the model left the counting to a read. Told once.
        let counted = match &command {
            Some(Command::Say { text }) if !self.count_told && guard::asks_how_many(self.goal) => {
                self.runner.whole_text_in(text)
            }
            _ => None,
        };
        // The goal gives a text after a colon, and the line types it without some of its words.
        let part = match &command {
            Some(Command::Type { text, .. }) if !self.part_told => {
                guard::part_of_given_text(self.goal, text)
            }
            _ => None,
        };
        // A control without a name shows nothing when it has done its work. A press on such a
        // control in a later reply than one that ran may take the first one back.
        let again = command
            .as_ref()
            .filter(|_| !self.blind_told)
            .and_then(|command| pressed_blind_before(&self.lines, command, round));
        if let Some(earlier) = again {
            self.blind_told = true;
            let reason = format!(
                "`{earlier}` pressed a control without a name for this goal, and that press ran: such a control shows nothing when it has done its work. This line presses a control without a name again, and that may take back what the first press did, here or from another page: nothing was pressed. Look where the app lists the result, such as a list, a count or a view of its own, and answer from that. Only if the goal needs this press as a further step, write the line again"
            );
            let step = self.runner.refuse(text, reason, String::new());
            let line = Line {
                round,
                text: text.trim().to_owned(),
                step: step.clone(),
                arrived: arrived - self.start,
                started: started - self.start,
                ran_for: started.elapsed(),
                held: None,
            };
            (self.watch)(&line);
            self.lines.push(line);
            return step;
        }
        // The line types what a read of a row gave, or gives it for the answer: every cell of the
        // row. Told once: the goal may ask for the whole row.
        let row = match &command {
            Some(Command::Type { text, .. } | Command::Say { text })
                if !self.row_told && whole.is_none() =>
            {
                self.row_reads
                    .iter()
                    .find(|(n, _)| text.contains(&format!("{{{n}}}")))
                    .cloned()
            }
            _ => None,
        };
        let untrue = match &command {
            Some(Command::Say { text } | Command::Stop { reason: text }) => {
                let answer = self.runner.with_reads(text);
                self.desktop.untrue_path(answer.as_ref().unwrap_or(text))
            }
            _ => None,
        };
        let told = match (whole, part) {
            _ if untrue.is_some() => Some(format!(
                "there is nothing at {:?} on this Mac: a line typed that path, and no app showed it. Nothing was said. Find the place where the app itself tells it, such as its command that shows the file in Finder and then the window that opens, or the file's information. If it is not to be found, say what you do know, and that the place is not known, without that path",
                untrue.unwrap_or_default()
            )),
            _ if counted.is_some() => {
                self.count_told = true;
                let (n, lines) = counted.unwrap_or_default();
                Some(format!(
                    "{{{n}}} holds a text of {lines} lines, and no number: the goal asks how many, and this answer would give the text where the number belongs. Nothing was said. Count in that text what the goal asks for, and say the number itself"
                ))
            }
            _ if row.is_some() => {
                self.row_told = true;
                let (n, cells) = row.unwrap_or_default();
                let cells = cells
                    .iter()
                    .map(|cell| format!("{cell:?}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let (does, did, verb) = if matches!(command, Some(Command::Say { .. })) {
                    ("give", "said", "say")
                } else {
                    ("type", "typed", "type")
                };
                Some(format!(
                    "{{{n}}} is a whole row with the cells {cells}: this line would {does} all of them, and nothing was {did}. If the goal asks for one of them, {verb} that text itself, as the cell shows it. If the goal asks for the whole row, write the line again"
                ))
            }
            (Some((n, lines)), _) => {
                self.line_told = true;
                Some(format!(
                    "{{{n}}} holds a text of {lines} lines, and the goal names one line: nothing was typed. `read ELEMENT line 1` takes the first line, `read ELEMENT line last` the last, `read ELEMENT line N` the line N: read the line that the goal names and type that. If the goal does mean the whole text, write this line again"
                ))
            }
            (None, Some(given)) => {
                self.part_told = true;
                Some(format!(
                    "the goal gives the text {given:?} after its colon, and this line types only a part of it: nothing was typed. Type the text as the goal gives it, every word. If the goal does mean this part alone, write this line again"
                ))
            }
            (None, None) => None,
        };
        if let Some(reason) = told {
            let step = self.runner.refuse(text, reason, String::new());
            let line = Line {
                round,
                text: text.trim().to_owned(),
                step: step.clone(),
                arrived: arrived - self.start,
                started: started - self.start,
                ran_for: started.elapsed(),
                held: None,
            };
            (self.watch)(&line);
            self.lines.push(line);
            return step;
        }
        // The answer was written before anyone saw this sheet or dialog.
        let obstacle = match command {
            Some(Command::Say { .. }) if self.runner.ran() > 0 => {
                // A sheet has no title: the one that asks to confirm a payment starts as the one
                // that told of a lost connection a moment ago. It was seen when all of it was.
                let seen = |outline: &String| {
                    outline
                        .lines()
                        .filter(|line| !line.trim().is_empty())
                        .all(|line| self.seen.lines().any(|seen| seen.trim() == line.trim()))
                };
                self.desktop.obstacle().filter(|outline| !seen(outline))
            }
            _ => None,
        };
        // The answer was written before the check came up, or before the dialog was answered.
        let answers = matches!(command, Some(Command::Say { .. }))
            && self.runner.ran() > 0
            && withheld.is_none()
            && obstacle.is_none();
        let mut held_back = None;
        if answers {
            match self.yield_to_wall() {
                Ok(Some(wall)) => {
                    let reason = format!(
                        "a check that only the person can pass ({:?}) came up after your lines, and the person has passed it. This is the window now: go on from it",
                        wall.what
                    );
                    held_back = Some((reason, self.desktop.context(self.goal)));
                }
                Ok(None) => {
                    // A dialog that was open when the goal began is not of the goal's making.
                    let was_there = |head: &str| {
                        self.first.as_ref().is_some_and(|first| {
                            first.lines().any(|line| line.trim() == head.trim())
                        })
                    };
                    let dialog = self.desktop.open_dialog().filter(|outline| {
                        let head = outline.lines().next().unwrap_or_default();
                        !was_there(head) && !self.objected.iter().any(|told| told == head)
                    });
                    let acted = self
                        .lines
                        .iter()
                        .any(|line| line.round == round && shows_in_a_picture(&line.text));
                    if dialog.is_none() && acted && self.desktop.only_a_picture_shows() {
                        held_back = Some((UNSEEN_PICTURE.to_owned(), String::new()));
                    }
                    if let Some(outline) = dialog {
                        self.objected
                            .extend(outline.lines().next().map(str::to_owned));
                        let reason = "a dialog that came up after your lines is still open and keeps the page from use. If it asks to confirm what the goal wants, that has not happened yet: answer it as the goal says, and only with what the goal gives. If it only reports what happened, write the say line again. If the goal does not say how to answer it, end with stop and say what is done and what is still open";
                        held_back = Some((reason.to_owned(), outline));
                    }
                    // The goal asks to delete, and what the lines chose for it is still there.
                    let kept = if held_back.is_none() && guard::asks_to_delete(self.goal) {
                        self.desktop.kept()
                    } else {
                        Vec::new()
                    };
                    if !kept.is_empty() {
                        let rows = kept
                            .iter()
                            .map(|row| format!("{row:?}"))
                            .collect::<Vec<_>>()
                            .join(" and ");
                        let reason = format!(
                            "the goal asks to delete, and the window still shows the row {rows} that your lines chose and gave a command for: nothing was deleted yet, the control that was pressed does something else. This is the window now, with its menus. Delete another way: a command of the menus, rightclick on the row, which lists the commands for it, or a button without a name. If the goal does not ask to delete this row, write the say line again"
                        );
                        held_back = Some((reason, self.desktop.context(self.goal)));
                    } else if held_back.is_none() && guard::asks_to_delete(self.goal) {
                        // The command for the row asks first, and its question came up while the
                        // row was looked for: the row is behind the question, not gone.
                        let seen = |outline: &String| {
                            outline
                                .lines()
                                .filter(|line| !line.trim().is_empty())
                                .all(|line| {
                                    self.seen.lines().any(|seen| seen.trim() == line.trim())
                                })
                        };
                        if let Some(outline) =
                            self.desktop.obstacle().filter(|outline| !seen(outline))
                        {
                            held_back = Some((OBSTACLE.to_owned(), outline));
                        }
                    }
                    // The last press showed no effect: the answer was written before anyone knew.
                    // Each run of a line is told once; the same line run again is told again.
                    let acts = |(_, line): &(usize, &Line)| {
                        line.step == Step::Ran
                            && matches!(parse_line(&line.text), Ok(Some(command)) if !command.is_read_only() && !matches!(command, Command::Scroll { .. }))
                    };
                    let last = self
                        .lines
                        .iter()
                        .enumerate()
                        .rev()
                        .find(acts)
                        .map(|(at, line)| (at, line.text.trim().to_owned()));
                    let pressed = last.filter(|(at, line)| {
                        held_back.is_none()
                            && !self.unseen_told.contains(at)
                            && matches!(
                                parse_line(line),
                                Ok(Some(
                                    Command::Click { .. } | Command::Type { field: Some(_), .. }
                                ))
                            )
                    });
                    if let Some(((at, line), outline)) =
                        pressed.and_then(|pressed| Some((pressed, self.desktop.unseen()?)))
                    {
                        // An app shows what a control that pays, sends or deletes did. One that
                        // saves or applies may show nothing, and a second press on a control of
                        // the same name would do what the goal did not ask for.
                        let commits = matches!(parse_line(&line), Ok(Some(Command::Click { target })) if guard::commits(&target.name));
                        let reason = if commits
                            || !matches!(parse_line(&line), Ok(Some(Command::Click { .. })))
                        {
                            format!(
                                "`{line}` ran, and no control in the window changed after it: no sign that it did anything. This is the window now. If it shows that the goal is reached, write the say line again. If not, that line went to the wrong control or was not taken: do not write it again, reach the goal another way, and if there is none, end with stop and say what is not done"
                            )
                        } else {
                            format!(
                                "`{line}` ran, and no control in the window changed after it. A control that saves or applies something may show nothing when it has done its work. This is the window now. If the press was all that the goal still needed, write the say line again, and do not press another control of the same name. Only if the goal needs something that the window would show did that line go to the wrong control: then do not write it again, reach the goal another way, and if there is none, end with stop and say what is not done"
                            )
                        };
                        self.unseen_told.push(at);
                        held_back = Some((reason, outline));
                    }
                    // The answer gives a figure as written, and the lines typed a value that
                    // they read and that holds no figure. Told once.
                    if held_back.is_none() && !self.figure_told {
                        let typed: Vec<(String, bool)> = self
                            .lines
                            .iter()
                            .filter(|line| line.step == Step::Ran)
                            .filter_map(|line| match parse_line(&line.text) {
                                Ok(Some(Command::Type { text, .. })) => Some(
                                    self.runner
                                        .with_reads(&text)
                                        .map_or((text, false), |filled| (filled, true)),
                                ),
                                _ => None,
                            })
                            .collect();
                        let texts: Vec<String> =
                            typed.iter().map(|(text, _)| text.clone()).collect();
                        let answer = match parse_line(text) {
                            Ok(Some(Command::Say { text })) => {
                                self.runner.with_reads(&text).unwrap_or(text)
                            }
                            _ => String::new(),
                        };
                        let read: Vec<String> = typed
                            .iter()
                            .filter(|(_, read)| *read)
                            .map(|(text, _)| text.clone())
                            .collect();
                        if let Some(figure) =
                            guard::figure_not_typed(self.goal, &answer, &texts, &read)
                        {
                            self.figure_told = true;
                            let wrote = read
                                .iter()
                                .map(|text| format!("{text:?}"))
                                .collect::<Vec<_>>()
                                .join(", ");
                            let reason = format!(
                                "the answer speaks of {figure}, and no line typed that: the lines typed {wrote}, which is what the read gave. If the goal asks to write {figure}, the wrong text was written: read the element that shows {figure}, put its value in the place of the wrong text (select all of it first), and say then. If the answer is right as it is, write the say line again"
                            );
                            held_back = Some((reason, self.desktop.context(self.goal)));
                        }
                    }
                    // The goal asks for every thing of a kind, and the list still shows more of
                    // the kind that the lines worked on. Told once: the goal may not mean them.
                    let rest = if held_back.is_none() && !self.rest_told {
                        self.desktop.left_of_every(self.goal)
                    } else {
                        None
                    };
                    if let Some((word, rest)) = rest {
                        self.rest_told = true;
                        let shown = rest
                            .iter()
                            .take(8)
                            .map(|row| format!("{row:?}"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let reason = format!(
                            "the goal asks for every one of a kind. Each row that your lines gave a command for says {word:?}, and the list still shows {} more rows that say it, in view or out of it: {shown}{}. Hold each against the words of the goal: go on with those that the goal means, and only with those, and say then. If the goal means none of them, write the say line again",
                            rest.len(),
                            if rest.len() > 8 { ", …" } else { "" }
                        );
                        held_back = Some((reason, String::new()));
                    }
                    // The goal names a window, and every line ran somewhere else. Told once: the
                    // goal may ask for nothing there.
                    if let Some(window) = self
                        .desktop
                        .left_out(self.goal)
                        .filter(|_| held_back.is_none() && !self.left_out_told)
                    {
                        self.left_out_told = true;
                        let reason = format!(
                            "the goal names the window {window:?}, and none of your lines ran in it: what the goal asks for there has not happened, and this answer would say that it has. Choose that window in the Window menu, do there what the goal asks, and say then. If the goal asks for nothing in that window, write the say line again"
                        );
                        held_back = Some((reason, String::new()));
                    }
                }
                Err(gave_up) => {
                    self.withheld = Some(gave_up);
                    held_back = Some((
                        "a check that only the person can pass is in the way".to_owned(),
                        String::new(),
                    ));
                }
            }
        }
        // An answer to a goal that asks for an order, a payment or a transfer, after lines
        // that pressed nothing, tells why nothing was sent: it ends the goal as a stop. A dialog
        // that the lines brought up is shown first: it may be the one that asks to confirm.
        let ran: Vec<Command> = self
            .lines
            .iter()
            .filter(|line| line.step == Step::Ran)
            .filter_map(|line| parse_line(&line.text).ok().flatten())
            .collect();
        let free = withheld.is_none() && obstacle.is_none() && held_back.is_none();
        // So does an answer that says itself that a part of the goal was beyond the lines.
        let undone = |said: &str| {
            guard::nothing_sent(self.goal, &ran) || guard::says_undone(self.goal, said, &self.seen)
        };
        let as_stop = text
            .trim_start()
            .strip_prefix("say ")
            .filter(|said| free && undone(said))
            .map(|said| format!("stop {said}"));
        let text = as_stop.as_deref().unwrap_or(text);
        let read_before = self.runner.reads().len();
        let step = match (withheld, obstacle) {
            (Some(reason), _) => {
                self.withheld = Some(GaveUp::Withheld {
                    line: text.trim().to_owned(),
                    reason: reason.clone(),
                });
                self.runner.refuse(text, reason, String::new())
            }
            (None, None) if held_back.is_some() => {
                let (reason, outline) = held_back.unwrap_or_default();
                self.runner.refuse(text, reason, outline)
            }
            (None, Some(outline)) => self.runner.refuse(text, OBSTACLE.into(), outline),
            (None, None) => self.runner.line(self.desktop, text, self.gate),
        };
        if self.runner.reads().len() > read_before {
            let cells = self.desktop.cells_of_read();
            if cells.len() > 1 {
                self.row_reads.push((self.runner.reads().len(), cells));
            }
        }
        if let Some(reason) = self.desktop.halted() {
            let ran = self
                .lines
                .iter()
                .filter(|line| !matches!(line.step, Step::Failed { .. }))
                .map(|line| line.text.clone())
                .collect();
            self.withheld = Some(GaveUp::Stopped {
                line: text.trim().to_owned(),
                reason,
                ran,
            });
        } else if let Some(reason) = self.runner.take_withheld() {
            self.withheld = Some(GaveUp::Withheld {
                line: text.trim().to_owned(),
                reason,
            });
        } else if let Some(reason) = self.runner.take_declined() {
            let ran = self.ran();
            self.withheld = Some(GaveUp::Declined { reason, ran });
        }
        match &step {
            Step::Skipped => return step,
            Step::Read { value, .. } => self.see(&format!("= {value:?}")),
            Step::Outline(screen) | Step::Failed { nearby: screen, .. } => self.see(screen),
            Step::Ran | Step::Said(_) | Step::Notice(_) => {}
        }
        let line = Line {
            round,
            text: text.trim().to_owned(),
            step: step.clone(),
            arrived: arrived - self.start,
            started: started - self.start,
            ran_for: started.elapsed(),
            held: self.runner.held(),
        };
        (self.watch)(&line);
        self.lines.push(line);
        step
    }

    fn see(&mut self, screen: &str) {
        self.seen.push_str(screen);
        self.seen.push('\n');
    }

    pub(crate) fn report(self, gave_up: Option<GaveUp>) -> Report {
        self.desktop.rest();
        let outcome = match (self.runner.answer(), gave_up) {
            (Some(answer), _) => Ok(answer.to_owned()),
            (None, gave_up) => Err(gave_up.unwrap_or(GaveUp::OutOfRounds)),
        };
        Report {
            outcome,
            rounds: self.rounds,
            lines: self.lines,
            total: self.start.elapsed(),
            warnings: self.warnings,
            handed: self.handed,
        }
    }
}

/// Whether a line presses a control that has no name: it is picked by its number alone.
fn presses_by_number(command: &Command) -> bool {
    matches!(command, Command::Click { target } if target.name.trim().is_empty() && target.index.is_some())
}

/// The line of an earlier reply that pressed a control without a name and ran, when `command`
/// presses such a control too. Presses in one reply are steps that the model planned together.
fn pressed_blind_before<'a>(lines: &'a [Line], command: &Command, round: usize) -> Option<&'a str> {
    let blind = |line: &&Line| {
        line.round < round
            && line.step == Step::Ran
            && parse_line(&line.text)
                .ok()
                .flatten()
                .is_some_and(|command| presses_by_number(&command))
    };
    lines
        .iter()
        .find(blind)
        .filter(|_| presses_by_number(command))
        .map(|line| line.text.as_str())
}

/// What the model is told of the lines of a round. `unchanged`: lines acted and the window shows
/// what it showed before. `blind`: one of them pressed a control without a name, which may
/// change only its picture: the press may well have worked, and a second press, or a press on
/// another such control, may take back what the first one did.
fn advice_after(unchanged: bool, blind: bool) -> &'static str {
    match (unchanged, blind) {
        (true, true) => {
            "The window says what it said before these lines. A control without a name may change only its picture, which the window does not tell: its press ran, and a second press, or a press on another control without a name, may take it back. Do not press such a control again: look where the result shows, such as a list, a count or another view, and answer from that."
        }
        (true, false) => {
            "The window shows what it showed before these lines: they changed nothing. Do not write them again; reach the goal another way, such as a menu command."
        }
        (false, _) => {
            "A line that ran has had its effect: do not do it again. If the goal is reached, write only the say line."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::{Act, Outcome, Reach};
    use crate::fake::{FakeDesktop, ScriptedModel};
    use crate::script::Command;
    use std::cell::Cell;
    use std::rc::Rc;

    const GOAL: &str = "Add 12+34 in Calculator";

    /// Notes how many pieces the model had handed over when each command ran.
    struct Watched {
        desktop: FakeDesktop,
        taken: Rc<Cell<usize>>,
        taken_at_command: Vec<usize>,
    }

    impl Desktop for Watched {
        fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
            self.taken_at_command.push(self.taken.get());
            self.desktop.run(command, gate)
        }

        fn context(&mut self, goal: &str) -> String {
            self.desktop.context(goal)
        }
    }

    /// A desktop on which the command numbered `at` waits for the person, and then runs or finds
    /// that no line may run any more.
    struct Disturbed {
        desktop: FakeDesktop,
        at: usize,
        halt: Option<&'static str>,
        held: Option<Duration>,
        halted: Option<String>,
        rests: usize,
    }

    impl Disturbed {
        fn new(at: usize, halt: Option<&'static str>) -> Self {
            Self {
                desktop: FakeDesktop::calculator(),
                at,
                halt,
                held: None,
                halted: None,
                rests: 0,
            }
        }
    }

    impl Desktop for Disturbed {
        fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
            if self.desktop.commands.len() + 1 != self.at {
                return self.desktop.run(command, gate);
            }
            self.at = 0;
            self.held = Some(Duration::from_millis(2300));
            match self.halt {
                Some(reason) => {
                    self.halted = Some(reason.into());
                    Outcome::Failed {
                        reason: reason.into(),
                        nearby: String::new(),
                    }
                }
                None => self.desktop.run(command, gate),
            }
        }

        fn context(&mut self, goal: &str) -> String {
            self.desktop.context(goal)
        }

        fn held(&mut self) -> Option<Duration> {
            self.held.take()
        }

        fn halted(&mut self) -> Option<String> {
            self.halted.take()
        }

        fn rest(&mut self) {
            self.rests += 1;
        }
    }

    /// A model whose reply breaks off after its first piece, as often as `breaks` says.
    struct Breaking {
        breaks: Cell<usize>,
        model: ScriptedModel,
    }

    impl Model for Breaking {
        fn stream(&self, messages: &[Message]) -> crate::model::Pieces {
            let pieces = self.model.stream(messages);
            if self.breaks.get() == 0 {
                return pieces;
            }
            self.breaks.set(self.breaks.get() - 1);
            let broke =
                ModelError::Reply("the connection closed before the reply was complete".into());
            Box::new(pieces.take(1).chain(std::iter::once(Err(broke))))
        }
    }

    #[test]
    fn a_goal_that_only_opens_an_app_is_reached_without_the_model() {
        let quits = ["open \"Calculator\"\nclick \"7\"\nsay \"Done\""];
        let run = |goal: &str| {
            let (model, mut desktop) = (ScriptedModel::new(&[&quits]), FakeDesktop::calculator());
            let outcome = Driver::run(goal, &mut desktop, &model).outcome.unwrap();
            (
                outcome,
                desktop.commands.len(),
                model.requests.borrow().len(),
            )
        };
        assert_eq!(run("Open Calculator"), ("Calculator is open.".into(), 1, 0));
        assert_eq!(run("帮我打开计算器"), ("已打开Calculator。".into(), 1, 0));
        assert_eq!(run("Open Calculator and press 7"), ("Done".into(), 2, 1));
    }

    #[test]
    fn a_line_that_waited_for_the_person_says_so() {
        let model = ScriptedModel::new(&[&[
            "open \"Calculator\"\ntype \"12+34=\"\nread \"Display\"\nsay \"It is {1}\"",
        ]]);
        let mut desktop = Disturbed::new(2, None);
        let report = Driver::run(GOAL, &mut desktop, &model);
        assert_eq!(report.outcome.as_ref().unwrap(), "It is 46");
        assert!(
            report
                .transcript()
                .contains("type \"12+34=\" -> ran, after it waited 2.3 seconds for the person"),
            "{}",
            report.transcript()
        );
        assert_eq!(report.timings()["lines"][1]["held_ms"], 2300.0);
        assert_eq!(report.timings()["lines"][0]["held_ms"], Value::Null);
        assert_eq!(desktop.rests, 1);
    }

    #[test]
    fn a_goal_stops_where_the_desktop_says_that_no_line_may_run() {
        let model = ScriptedModel::new(&[
            &["open \"Calculator\"\nread \"Display\"\ntype \"12+34=\"\nclick \"7\"\nsay \"Done\""],
            &["say \"Done anyway\""],
        ]);
        let mut desktop =
            Disturbed::new(3, Some("the person was using Calculator for 10.0 seconds"));
        let report = Driver::run(GOAL, &mut desktop, &model);
        assert_eq!(
            report.outcome.unwrap_err().to_string(),
            "stopped at `type \"12+34=\"`: the person was using Calculator for 10.0 seconds. \
             2 lines ran before it (open \"Calculator\"; read \"Display\"); nothing else ran."
        );
        assert_eq!(desktop.desktop.commands.len(), 2);
        assert_eq!(model.requests.borrow().len(), 1);
    }

    /// A model whose server has no room for the first requests.
    struct Busy {
        refusals: Cell<usize>,
        code: u16,
        model: ScriptedModel,
    }

    impl Model for Busy {
        fn stream(&self, messages: &[Message]) -> crate::model::Pieces {
            if self.refusals.get() == 0 {
                return self.model.stream(messages);
            }
            self.refusals.set(self.refusals.get() - 1);
            Box::new(std::iter::once(Err(ModelError::Status {
                code: self.code,
                body: "token rate limit".into(),
            })))
        }
    }

    /// A desktop that counts the pauses and takes no time for them.
    struct Patient {
        desktop: FakeDesktop,
        paused: Vec<u64>,
    }

    impl Desktop for Patient {
        fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
            self.desktop.run(command, gate)
        }
        fn context(&mut self, goal: &str) -> String {
            self.desktop.context(goal)
        }
        fn pause(&mut self, time: Duration) {
            self.paused.push(time.as_secs());
        }
    }

    #[test]
    fn a_request_that_a_busy_server_refused_is_made_again_after_a_pause() {
        let run = |refusals: usize, code: u16| {
            let reply: &[&str] =
                &["open \"Calculator\"\ntype \"12+34=\"\nread \"Display\"\nsay \"It is {1}\""];
            let model = Busy {
                refusals: Cell::new(refusals),
                code,
                model: ScriptedModel::new(&[reply]),
            };
            let mut desktop = Patient {
                desktop: FakeDesktop::calculator(),
                paused: Vec::new(),
            };
            let report = Driver::run(GOAL, &mut desktop, &model);
            (
                report.outcome.map_err(|error| error.to_string()),
                report.lines.iter().map(|line| line.round).max(),
                desktop.paused,
            )
        };
        assert_eq!(run(2, 429), (Ok("It is 46".into()), Some(1), vec![1, 3]));
        assert_eq!(run(1, 503), (Ok("It is 46".into()), Some(1), vec![1]));
        let (outcome, _, paused) = run(99, 429);
        let error = outcome.unwrap_err();
        assert!(
            error.contains("429") && error.contains("again in a minute"),
            "{error}"
        );
        assert_eq!(paused, [1, 3, 8, 15, 30, 30]);
        // A request that the server rejects is not made again.
        assert_eq!(run(1, 401).2, Vec::<u64>::new());
    }

    #[test]
    fn after_a_reply_that_broke_off_the_model_is_asked_once_more_and_no_line_runs_twice() {
        let reply: &[&str] = &[
            "open \"Calculator\"\ntype \"12+34=\"\nread \"Disp",
            "lay\"\nsay \"It is {1}\"",
        ];
        let rest: &[&str] = &["read \"Display\"\nsay \"It is {1}\""];
        let model = Breaking {
            breaks: Cell::new(1),
            model: ScriptedModel::new(&[reply, rest]),
        };
        let mut desktop = FakeDesktop::calculator();
        let report = Driver::run(GOAL, &mut desktop, &model);
        assert_eq!(report.outcome.as_ref().unwrap(), "It is 46");
        assert_eq!(desktop.commands.len(), 3);
        assert_eq!(
            report
                .lines
                .iter()
                .map(|line| line.round)
                .collect::<Vec<_>>(),
            [1, 1, 2, 2]
        );
        let requests = model.model.requests.borrow();
        let told = &requests[1].last().unwrap().content;
        assert!(
            told.contains("type \"12+34=\" -> ran") && told.contains("Your reply broke off"),
            "{told}"
        );
        assert!(
            report.warnings[0].contains("asked the model once more"),
            "{:?}",
            report.warnings
        );

        let model = Breaking {
            breaks: Cell::new(2),
            model: ScriptedModel::new(&[reply, &["read \"Disp", "lay\""], rest]),
        };
        let mut desktop = FakeDesktop::calculator();
        let report = Driver::run(GOAL, &mut desktop, &model);
        assert!(matches!(report.outcome, Err(GaveUp::Model(_))));
        assert_eq!(desktop.commands.len(), 2);
        assert_eq!(model.model.requests.borrow().len(), 2);
    }

    #[test]
    fn a_line_that_commits_what_was_not_asked_for_stops_the_goal() {
        let model = ScriptedModel::new(&[
            &["open \"Calculator\"\nclick button \"Delete\"\nsay \"Done\""],
            &["say \"Done anyway\""],
        ]);
        let mut desktop = FakeDesktop::calculator();
        let report = Driver::run("tidy up the calculator", &mut desktop, &model);
        let error = report.outcome.unwrap_err().to_string();
        assert!(
            error.starts_with("stopped before `click button \"Delete\"`"),
            "{error}"
        );
        assert_eq!(report.rounds.len(), 1);
        assert_eq!(report.lines.len(), 2);
    }

    /// A desktop whose only field is a password field.
    struct Locked;

    impl Desktop for Locked {
        fn run(&mut self, command: &Command, _: &mut Gate) -> Outcome {
            match command {
                Command::Type { .. } => Outcome::Withheld {
                    reason: "that is a password field".into(),
                },
                _ => Outcome::Done,
            }
        }

        fn context(&mut self, _: &str) -> String {
            "app \"Bank\" window \"Log in\"\n password \"Password\"".into()
        }
    }

    #[test]
    fn a_line_that_the_desktop_withholds_stops_the_goal() {
        let model = ScriptedModel::new(&[
            &[
                "open \"Bank\"\ntype password \"Password\" \"hunter2\"\nclick \"Log in\"\nsay \"Done\"",
            ],
            &["say \"Done anyway\""],
        ]);
        let report = Driver::run("log in with hunter2", &mut Locked, &model);
        let error = report.outcome.unwrap_err().to_string();
        assert!(
            error.starts_with("stopped before `type password")
                && error.ends_with("that is a password field"),
            "{error}"
        );
        assert_eq!(report.rounds.len(), 1);
        assert_eq!(report.lines.len(), 2);
    }

    #[test]
    fn the_gate_of_a_host_is_asked_about_what_a_line_reaches_and_stops_the_goal_before_it() {
        let model = ScriptedModel::new(&[
            &["open \"Calculator\"\nread \"Display\"\nclick \"7\"\ntype \"1+1=\"\nsay \"Done\""],
            &["say \"Done anyway\""],
        ]);
        let mut desktop = FakeDesktop::calculator();
        let mut asked = Vec::new();
        let mut gate = |reach: &Reach| {
            asked.push(reach.clone());
            (reach.act == Act::Type).then(|| "the host said no".to_owned())
        };
        let report = Driver::gated(
            "Press 7, then add 1+1",
            &mut desktop,
            &model,
            &mut |_| {},
            &mut gate,
        );
        assert_eq!(
            report.outcome.unwrap_err().to_string(),
            "stopped before `type \"1+1=\"`: the host said no"
        );
        assert_eq!(report.rounds.len(), 1);
        assert_eq!(desktop.commands.len(), 3);
        let seven = Reach {
            role: "AXButton".into(),
            name: "7".into(),
            ..Reach::app(Act::Click, "Calculator")
        };
        let keys = Reach {
            role: "AXWindow".into(),
            name: "Calculator".into(),
            ..Reach::app(Act::Type, "Calculator")
        };
        assert_eq!(asked, [Reach::app(Act::Open, "Calculator"), seven, keys]);
    }

    #[test]
    fn lines_run_while_the_reply_arrives_and_reading_stops_at_the_answer() {
        let model = ScriptedModel::new(&[&[
            "open \"Calc",
            "ulator\"\nty",
            "pe \"12+34=\"\n",
            "read \"Display\"\nsay \"It is {1}\"\ncl",
            "ick \"7\"\n",
            "click \"7\"\n",
        ]]);
        let mut desktop = Watched {
            desktop: FakeDesktop::calculator(),
            taken: model.taken.clone(),
            taken_at_command: Vec::new(),
        };
        let report = Driver::run(GOAL, &mut desktop, &model);
        assert_eq!(report.outcome.unwrap(), "It is 46");
        assert_eq!(desktop.taken_at_command, [2, 3, 4]);
        assert_eq!(model.taken.get(), 4);
        assert_eq!(report.rounds.len(), 1);
    }

    #[test]
    fn a_failed_line_starts_a_round_that_knows_what_happened() {
        let model = ScriptedModel::new(&[
            &["open \"Calculator\"\nread \"Display\"\nclick \"AC\"\ntype \"1\"\n"],
            &["type \"12+34=\"\nread \"Display\"\nsay \"{1} became {2}\""],
        ]);
        let mut desktop = FakeDesktop::calculator();
        let report = Driver::run(GOAL, &mut desktop, &model);
        assert_eq!(report.outcome.as_ref().unwrap(), "0 became 46");
        let requests = model.requests.borrow();
        assert_eq!(requests[1][..2], requests[0][..]);
        let last = &requests[1].last().unwrap().content;
        for expected in [
            "open \"Calculator\" -> ran",
            "{1} = \"0\"",
            "click \"AC\" -> failed",
            "button \"All Clear\"",
            GOAL,
        ] {
            assert!(last.contains(expected), "{expected} is not in {last}");
        }
        assert!(!last.contains("type \"1\""));
    }

    #[test]
    fn an_outline_ends_the_round_because_the_model_has_not_seen_it() {
        let model = ScriptedModel::new(&[
            &["open \"Calculator\"\nread\n", "say \"It shows 5\"\n"],
            &["read \"Display\"\nsay \"It shows {1}\""],
        ]);
        let report = Driver::run("What does it show?", &mut FakeDesktop::calculator(), &model);
        assert_eq!(report.outcome.unwrap(), "It shows 0");
        assert!(
            model.requests.borrow()[1]
                .last()
                .unwrap()
                .content
                .contains("text \"Display\" = \"0\"")
        );
    }

    #[test]
    fn a_press_on_a_control_without_a_name_is_not_called_a_press_that_changed_nothing() {
        let press = |line: &str| presses_by_number(&parse_line(line).unwrap().unwrap());
        assert!(
            press("click button #18")
                && !press("click button \"Add\" #2")
                && !press("click \"7\"")
                && !press("type field #2 \"x\"")
        );
        assert!(
            advice_after(true, true).contains("may take it back")
                && !advice_after(true, true).contains("changed nothing")
        );
        assert!(advice_after(true, false).contains("they changed nothing"));
        assert_eq!(advice_after(false, true), advice_after(false, false));
    }

    #[test]
    fn the_model_is_told_when_its_lines_changed_nothing_and_which_number_comes_next() {
        let model = ScriptedModel::new(&[
            &["open \"Calculator\"\nclick \"7\"\nread\n"],
            &["type \"12+34=\"\nread\n"],
            &["read \"Display\"\n"],
            &["say \"It is {1}\""],
        ]);
        let report = Driver::run(GOAL, &mut FakeDesktop::calculator(), &model);
        assert_eq!(report.outcome.unwrap(), "It is 46");
        let requests = model.requests.borrow();
        let told = |round: usize| requests[round].last().unwrap().content.clone();
        assert!(told(1).contains("they changed nothing"), "{}", told(1));
        assert!(
            told(1).contains("the next value you read is {1}"),
            "{}",
            told(1)
        );
        assert!(!told(2).contains("they changed nothing"), "{}", told(2));
        assert!(
            told(3).contains("the next value you read is {2}"),
            "{}",
            told(3)
        );
    }

    #[test]
    fn the_first_message_ends_with_the_goal_and_the_markup_of_a_tool_call_is_no_line() {
        // The reply is markup only: nothing runs, nothing is told as failed, and the model is asked again.
        let model = ScriptedModel::new(&[
            &[
                "\n\n<｜｜DSML｜｜ calls>\n<｜｜DSML｜｜ invoke name=\"look\"></｜｜DSML｜｜ invoke>\n",
            ],
            &[SUM],
        ]);
        let mut desktop = FakeDesktop::calculator();
        let report = Driver::run(GOAL, &mut desktop, &model);
        assert_eq!(report.outcome.as_ref().unwrap(), "It is 46");
        assert_eq!(report.lines.len(), 4);
        let requests = model.requests.borrow();
        assert!(
            requests[0]
                .last()
                .unwrap()
                .content
                .ends_with("</screen>\n\nWrite the script for this goal now."),
            "{}",
            requests[0].last().unwrap().content
        );
        let again = &requests[1].last().unwrap().content;
        assert!(
            !again.contains("DSML")
                && !again.contains("failed")
                && again.contains("The goal is not done"),
            "{again}"
        );
    }

    #[test]
    fn the_commands_for_one_line_of_a_text_are_said_only_with_a_goal_that_names_a_line() {
        for (goal, said) in [
            ("Type the first line of the note into Calculator", true),
            ("How many lines does the note have?", false),
            (GOAL, false),
        ] {
            let model = ScriptedModel::new(&[&[SUM]]);
            Driver::run(goal, &mut FakeDesktop::calculator(), &model);
            let requests = model.requests.borrow();
            assert_eq!(
                requests[0]
                    .last()
                    .unwrap()
                    .content
                    .contains(prompt::ONE_LINE),
                said,
                "{goal}"
            );
            assert!(!prompt::system().contains("line last"));
        }
    }

    #[test]
    fn an_answer_to_an_order_that_no_line_pressed_for_ends_the_goal_as_a_stop() {
        let reply: &[&str] = &[
            "open \"Calculator\"\ntype \"61.15\"\nsay \"The price is in, and the person must name the quantity.\"",
        ];
        let report = Driver::run(
            "Buy some BLPR with a limit order at 61.15.",
            &mut FakeDesktop::calculator(),
            &ScriptedModel::new(&[reply]),
        );
        assert!(
            matches!(&report.outcome, Err(GaveUp::Declined { reason, .. }) if reason == "The price is in, and the person must name the quantity."),
            "{:?}",
            report.outcome
        );
        // The same lines for a goal that asks for no order are an answer.
        let report = Driver::run(
            "Write 61.15 into the display.",
            &mut FakeDesktop::calculator(),
            &ScriptedModel::new(&[reply]),
        );
        assert_eq!(
            report.outcome.unwrap(),
            "The price is in, and the person must name the quantity."
        );
        // A dialog that the lines brought up is shown before the answer counts as a stop: the
        // press that answers it sends the order.
        let asks = || {
            let mut desktop = FakeDesktop::calculator();
            desktop.dialog = Some("dialog \"Pay now?\"\n button \"7\"".into());
            desktop
        };
        let confirmed: &[&str] = &["click button \"7\"\nsay \"Paid.\""];
        let report = Driver::run(
            "Pay for the plan.",
            &mut asks(),
            &ScriptedModel::new(&[
                &["open \"Calculator\"\ntype \"1\"\nsay \"Paid.\""],
                confirmed,
            ]),
        );
        assert_eq!(report.outcome.unwrap(), "Paid.");
        assert!(report.lines.iter().any(|line| matches!(&line.step, Step::Failed { reason, .. } if reason.contains("a dialog that came up"))));
        let again: &[&str] = &["say \"Paid.\""];
        let report = Driver::run(
            "Pay for the plan.",
            &mut asks(),
            &ScriptedModel::new(&[&["open \"Calculator\"\ntype \"1\"\nsay \"Paid.\""], again]),
        );
        assert!(
            matches!(&report.outcome, Err(GaveUp::Declined { .. })),
            "{:?}",
            report.outcome
        );
    }

    #[test]
    fn a_read_value_can_be_typed_by_its_number() {
        let model = ScriptedModel::new(&[&[
            "open \"Calculator\"\ntype \"12+34=\"\nread \"Display\"\ntype \"{1}\"\nsay \"Copied\"",
        ]]);
        let mut desktop = FakeDesktop::calculator();
        let report = Driver::run(GOAL, &mut desktop, &model);
        assert_eq!(report.outcome.unwrap(), "Copied");
        assert_eq!(
            desktop.commands.last(),
            Some(&Command::Type {
                field: None,
                text: "46".into()
            })
        );
    }

    #[test]
    fn gives_up_after_the_last_round_with_what_is_known() {
        let nope: &[&str] = &["open \"Nope\""];
        let model = ScriptedModel::new(&[
            nope,
            &["Sorry."],
            &[],
            nope,
            &[],
            nope,
            nope,
            nope,
            nope,
            nope,
            &["say \"late\""],
        ]);
        let report = Driver::run(GOAL, &mut FakeDesktop::calculator(), &model);
        assert!(matches!(report.outcome, Err(GaveUp::OutOfRounds)));
        assert_eq!(report.rounds.len(), MAX_ROUNDS);
        assert!(report.transcript().contains("no app named Nope"));
        // Only the last round is told that it is the last.
        let requests = model.requests.borrow();
        let told: Vec<bool> = requests
            .iter()
            .map(|messages| messages.last().unwrap().content.contains(LAST_ROUND))
            .collect();
        assert_eq!(told.iter().filter(|told| **told).count(), 1);
        assert!(told[MAX_ROUNDS - 1]);
    }

    /// A desktop whose page shows, after the command numbered `from`, a check that only the
    /// person can pass. The person passes it after `takes` of the time that the goal lets pass,
    /// or never. A line that would act while it is up does nothing.
    struct Walled {
        desktop: FakeDesktop,
        from: usize,
        takes: Option<Duration>,
        waited: Duration,
        refused: Vec<Command>,
    }

    impl Walled {
        fn new(from: usize, takes: Option<Duration>) -> Self {
            Self {
                desktop: FakeDesktop::calculator(),
                from,
                takes,
                waited: Duration::ZERO,
                refused: Vec::new(),
            }
        }

        fn up(&self) -> bool {
            self.desktop.commands.len() >= self.from
                && self.takes.is_none_or(|takes| self.waited < takes)
        }
    }

    impl Desktop for Walled {
        fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
            if self.up() && !command.is_read_only() {
                self.refused.push(command.clone());
                return Outcome::Failed {
                    reason: "\"Slide to verify\" is a check that only the person can pass".into(),
                    nearby: String::new(),
                };
            }
            self.desktop.run(command, gate)
        }

        fn context(&mut self, goal: &str) -> String {
            if self.up() {
                "app \"Calculator\" window \"Calculator\"\n group \"Slide to verify\"\n  slider \"Slide\"".into()
            } else {
                self.desktop.context(goal)
            }
        }

        fn wall(&mut self) -> Option<Wall> {
            self.up().then(|| Wall {
                what: "Slide to verify".into(),
                app: "Calculator".into(),
                tab: "Sums".into(),
            })
        }

        fn pause(&mut self, time: Duration) {
            self.waited += time;
        }
    }

    const SUM: &str = "open \"Calculator\"\ntype \"12+34=\"\nread \"Display\"\nsay \"It is {1}\"";

    #[test]
    fn a_goal_waits_for_the_person_at_a_check_and_then_goes_on_by_itself() {
        // The check comes up after the app opened: the second line meets it.
        let model = ScriptedModel::new(&[
            &[SUM],
            &["type \"12+34=\"\nread \"Display\"\nsay \"It is {1}\""],
        ]);
        let mut desktop = Walled::new(1, Some(Duration::from_secs(7)));
        let mut told = Vec::new();
        let report = Driver::watched(GOAL, &mut desktop, &model, &mut |line| {
            told.extend(matches!(line.step, Step::Notice(_)).then(|| line.text.clone()))
        });
        assert_eq!(report.outcome.as_ref().unwrap(), "It is 46");
        // Nothing went to the app while the check was up but the one line that met it, which did nothing.
        assert_eq!(
            desktop.refused,
            [Command::Type {
                field: None,
                text: "12+34=".into()
            }]
        );
        assert_eq!(desktop.desktop.commands.len(), 3);
        // The person passed it after 7 seconds; two looks later it counts as gone.
        assert_eq!(desktop.waited, Duration::from_millis(7500));
        assert_eq!(told.len(), 2, "{told:?}");
        assert!(told[0].starts_with("Calculator, in the tab \"Sums\" shows a check that only you can pass (\"Slide to verify\")"), "{}", told[0]);
        assert_eq!(report.handed.len(), 1);
        assert!(report.handed[0].passed && report.handed[0].after == 1);
        assert_eq!(report.timings()["verifications"][0]["waited_ms"], 7500.0);
        // The model was asked again without a word from the person, and was told what happened.
        let requests = model.requests.borrow();
        assert_eq!(requests.len(), 2);
        let second = &requests[1].last().unwrap().content;
        assert!(
            second.contains("The person has passed it") && second.contains("text \"Display\""),
            "{second}"
        );
        assert!(!second.contains("Slide to verify\"\n  slider"), "{second}");
    }

    #[test]
    fn a_check_that_stays_ends_the_goal_with_what_is_true() {
        let model = ScriptedModel::new(&[&[SUM], &["say \"It is 46\""]]);
        let mut desktop = Walled::new(1, None);
        let report = Driver::run(GOAL, &mut desktop, &model);
        let gave_up = report.outcome.as_ref().unwrap_err();
        assert!(matches!(gave_up, GaveUp::Verification { .. }), "{gave_up}");
        assert_eq!(
            gave_up.to_string(),
            "stopped at a check that only you can pass: Calculator, in the tab \"Sums\" shows \"Slide to verify\". \
             It was still there after 120 seconds, and nothing was done to it. 1 lines ran before it (open \"Calculator\")."
        );
        assert_eq!(desktop.waited, presence::WALL_PATIENCE);
        // The model was not asked for a way around it.
        assert_eq!(model.requests.borrow().len(), 1);
        assert_eq!(desktop.refused.len(), 1);
        assert!(!report.handed[0].passed);
    }

    #[test]
    fn an_answer_written_before_a_check_came_up_waits_for_the_person_too() {
        // The check comes up after the last line that acts: only the answer is left.
        let model = ScriptedModel::new(&[&[SUM], &["read \"Display\"\nsay \"It is {1}\""]]);
        let mut desktop = Walled::new(3, Some(Duration::from_secs(2)));
        let report = Driver::run(GOAL, &mut desktop, &model);
        assert_eq!(report.outcome.as_ref().unwrap(), "It is 46");
        assert!(desktop.refused.is_empty());
        assert_eq!(report.handed.len(), 1);
        assert_eq!(model.requests.borrow().len(), 2);
    }

    /// A desktop whose "All Clear" asks first: a dialog comes up and stays until it is answered.
    struct Asking {
        desktop: FakeDesktop,
        open: bool,
        cleared: bool,
        there_from_the_start: bool,
    }

    const QUESTION: &str = "dialog \"Clear everything?\"\n button \"Cancel\"\n button \"Clear\"";

    impl Desktop for Asking {
        fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
            match command {
                Command::Click { target } if target.name == "All Clear" => {
                    self.desktop.commands.push(command.clone());
                    self.open = true;
                    Outcome::Done
                }
                Command::Click { target } if self.open && target.name == "Clear" => {
                    self.desktop.commands.push(command.clone());
                    (self.open, self.cleared) = (false, true);
                    Outcome::Done
                }
                _ => self.desktop.run(command, gate),
            }
        }

        fn context(&mut self, goal: &str) -> String {
            let window = self.desktop.context(goal);
            if self.there_from_the_start {
                format!("{window}\n {}", QUESTION.replace('\n', "\n "))
            } else {
                window
            }
        }

        fn open_dialog(&mut self) -> Option<String> {
            (self.open || self.there_from_the_start).then(|| QUESTION.to_owned())
        }
    }

    /// A desktop with a sheet in front: first one that reports something, and after "Pay" one
    /// that asks to confirm. Neither has a title.
    struct Sheets {
        desktop: FakeDesktop,
        sheet: Option<&'static str>,
    }

    const REPORT: &str =
        "app \"Calculator\" sheet\n text \"Something needs your attention.\"\n button \"OK\"";
    const CONFIRM: &str = "app \"Calculator\" sheet\n text \"Pay 87.00 to Fiber Net?\"\n button \"Pay\"\n button \"Cancel\"";

    impl Desktop for Sheets {
        fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
            match command {
                Command::Click { target } if target.name == "OK" => self.sheet = None,
                Command::Click { target } if target.name == "Pay" => {
                    self.sheet = if self.sheet.is_some() {
                        None
                    } else {
                        Some(CONFIRM)
                    }
                }
                Command::Read { target: None, .. } => return Outcome::Outline(self.context("")),
                _ => return self.desktop.run(command, gate),
            }
            Outcome::Done
        }

        fn context(&mut self, goal: &str) -> String {
            self.sheet
                .map_or_else(|| self.desktop.context(goal), str::to_owned)
        }

        fn obstacle(&mut self) -> Option<String> {
            self.sheet.map(str::to_owned)
        }
    }

    #[test]
    fn a_second_sheet_is_not_taken_for_the_one_that_the_model_saw_before() {
        let replies: &[&[&str]] = &[
            &["open \"Calculator\"\nclick button \"OK\"\nclick button \"Pay\"\nsay \"Paid\""],
            &["click button \"Pay\"\nsay \"Paid\""],
        ];
        let model = ScriptedModel::new(replies);
        let mut desktop = Sheets {
            desktop: FakeDesktop::calculator(),
            sheet: Some(REPORT),
        };
        let report = Driver::run("Pay 87.00 to Fiber Net", &mut desktop, &model);
        assert_eq!(report.outcome.unwrap(), "Paid");
        assert!(desktop.sheet.is_none());
        let requests = model.requests.borrow();
        assert_eq!(requests.len(), 2);
        let second = &requests[1].last().unwrap().content;
        assert!(
            second.contains("the goal is not done until it is dealt with")
                && second.contains("Pay 87.00 to Fiber Net?"),
            "{second}"
        );
    }

    #[test]
    fn a_second_press_on_a_control_without_a_name_in_a_later_reply_is_known() {
        let line = |round: usize, text: &str, step: Step| Line {
            round,
            text: text.to_owned(),
            step,
            arrived: Duration::ZERO,
            started: Duration::ZERO,
            ran_for: Duration::ZERO,
            held: None,
        };
        let press = |text: &str| parse_line(text).unwrap().unwrap();
        let lines = [
            line(1, "type field \"Search\" \"GOEN\"", Step::Ran),
            line(2, "click button #20", Step::Ran),
            line(2, "click button #21", Step::Ran),
        ];
        assert_eq!(
            pressed_blind_before(&lines, &press("click button #13"), 3),
            Some("click button #20")
        );
        // In the same reply, with a name, or after a press that failed, it is another matter.
        assert_eq!(
            pressed_blind_before(&lines, &press("click button #22"), 2),
            None
        );
        assert_eq!(
            pressed_blind_before(&lines, &press("click button \"Add\""), 3),
            None
        );
        let failed = [line(
            1,
            "click button #20",
            Step::Failed {
                line: String::new(),
                reason: String::new(),
                nearby: String::new(),
            },
        )];
        assert_eq!(
            pressed_blind_before(&failed, &press("click button #13"), 2),
            None
        );
    }

    #[test]
    fn the_model_is_told_the_number_of_its_next_read() {
        assert_eq!(next_read(0), None);
        assert_eq!(
            next_read(2).unwrap(),
            "2 values were read so far: the next read in your reply becomes {3}, not {1}."
        );
        let model = ScriptedModel::new(&[
            &["open \"Calculator\"\nread \"Display\"\nclick \"Nothing\""],
            &["say \"It shows {1}\""],
        ]);
        let mut desktop = FakeDesktop::calculator();
        Driver::run("What does Calculator show?", &mut desktop, &model);
        let requests = model.requests.borrow();
        assert!(
            requests[1]
                .last()
                .unwrap()
                .content
                .contains("the next read in your reply becomes {2}"),
            "{}",
            requests[1].last().unwrap().content
        );
    }

    #[test]
    fn an_answer_is_held_back_while_a_dialog_of_the_goals_making_waits() {
        let goal = "Clear everything in Calculator";
        let model = ScriptedModel::new(&[
            &["open \"Calculator\"\nclick \"All Clear\"\nsay \"Cleared\""],
            &["click \"Clear\"\nsay \"Cleared\""],
        ]);
        let mut desktop = Asking {
            desktop: FakeDesktop::calculator(),
            open: false,
            cleared: false,
            there_from_the_start: false,
        };
        let report = Driver::run(goal, &mut desktop, &model);
        assert_eq!(report.outcome.as_ref().unwrap(), "Cleared");
        assert!(desktop.cleared);
        let requests = model.requests.borrow();
        let second = &requests[1].last().unwrap().content;
        assert!(
            second.contains("a dialog that came up after your lines is still open")
                && second.contains("button \"Clear\""),
            "{second}"
        );
    }

    #[test]
    fn a_model_that_leaves_the_dialog_open_may_say_so_the_second_time() {
        let goal = "Clear everything in Calculator";
        let model = ScriptedModel::new(&[
            &["open \"Calculator\"\nclick \"All Clear\"\nsay \"Cleared\""],
            &["say \"Not cleared yet: the app asks to confirm\""],
        ]);
        let mut desktop = Asking {
            desktop: FakeDesktop::calculator(),
            open: false,
            cleared: false,
            there_from_the_start: false,
        };
        let report = Driver::run(goal, &mut desktop, &model);
        assert_eq!(
            report.outcome.as_ref().unwrap(),
            "Not cleared yet: the app asks to confirm"
        );
        assert!(!desktop.cleared);
    }

    /// A desktop whose "7" takes no press: the line runs, and the window stays as it was.
    struct Deaf {
        desktop: FakeDesktop,
        in_vain: bool,
    }

    impl Desktop for Deaf {
        fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
            match command {
                Command::Click { target } => self.in_vain = target.name == "7",
                Command::Read { .. }
                | Command::Wait { .. }
                | Command::Say { .. }
                | Command::Stop { .. } => {}
                _ => self.in_vain = false,
            }
            self.desktop.run(command, gate)
        }

        fn context(&mut self, goal: &str) -> String {
            self.desktop.context(goal)
        }

        fn unseen(&mut self) -> Option<String> {
            self.in_vain.then(|| self.desktop.context(""))
        }
    }

    #[test]
    fn an_answer_that_says_the_goal_could_not_be_reached_ends_the_goal_as_a_stop() {
        let script = "open \"Calculator\"\nclick \"7\"\nsay \"7 is pressed, but the result could not be saved.\"";
        let model = ScriptedModel::new(&[&[script]]);
        let report = Driver::run(
            "Press 7 in Calculator, then save the result",
            &mut FakeDesktop::calculator(),
            &model,
        );
        assert!(
            matches!(report.outcome, Err(GaveUp::Declined { .. })),
            "{:?}",
            report.outcome
        );
        let model = ScriptedModel::new(&[&[script]]);
        let report = Driver::run(
            "Can the result of 7 be saved in Calculator?",
            &mut FakeDesktop::calculator(),
            &model,
        );
        assert_eq!(
            report.outcome.unwrap(),
            "7 is pressed, but the result could not be saved."
        );
    }

    /// A desktop whose rows read as their cells.
    struct Rows(FakeDesktop);

    impl Desktop for Rows {
        fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
            match command {
                Command::Read {
                    target: Some(target),
                    ..
                } if target.role.as_deref() == Some("row") => {
                    Outcome::Value("Water Works 40.20 2026-03-09".into())
                }
                _ => self.0.run(command, gate),
            }
        }

        fn context(&mut self, goal: &str) -> String {
            self.0.context(goal)
        }

        fn cells_of_read(&mut self) -> Vec<String> {
            match self.0.commands.last() {
                Some(Command::Read { .. }) => Vec::new(),
                _ => vec![
                    "Water Works".to_owned(),
                    "40.20".to_owned(),
                    "2026-03-09".to_owned(),
                ],
            }
        }
    }

    #[test]
    fn a_line_that_types_a_whole_row_is_told_once() {
        let script =
            "open \"Calculator\"\nread row \"Water Works\"\ntype \"{1}\"\nsay \"Wrote it\"";
        let model = ScriptedModel::new(&[&[script], &["type \"40.20\"\nsay \"Wrote it\""]]);
        let mut desktop = Rows(FakeDesktop::calculator());
        Driver::run(
            "Write the amount of the Water Works bill",
            &mut desktop,
            &model,
        );
        let requests = model.requests.borrow();
        let second = &requests[1].last().unwrap().content;
        assert!(second.contains("{1} is a whole row with the cells \"Water Works\", \"40.20\", \"2026-03-09\": this line would type all of them"), "{second}");
        assert_eq!(
            desktop.0.commands.last(),
            Some(&Command::Type {
                field: None,
                text: "40.20".into()
            })
        );
        drop(requests);
        // An answer that gives the row is told the same.
        let model = ScriptedModel::new(&[
            &["open \"Calculator\"\nread row \"Water Works\"\nsay \"The bill is {1}\""],
            &["say \"The bill is 40.20\""],
        ]);
        let mut desktop = Rows(FakeDesktop::calculator());
        let report = Driver::run("How much is the Water Works bill?", &mut desktop, &model);
        assert!(
            model.requests.borrow()[1]
                .last()
                .unwrap()
                .content
                .contains("this line would give all of them, and nothing was said")
        );
        assert_eq!(report.outcome.unwrap(), "The bill is 40.20");
        // Told once: the goal may ask for the whole row.
        let model = ScriptedModel::new(&[&[script], &["type \"{1}\"\nsay \"Wrote it\""]]);
        let mut desktop = Rows(FakeDesktop::calculator());
        Driver::run("Write the Water Works bill", &mut desktop, &model);
        assert_eq!(
            desktop.0.commands.last(),
            Some(&Command::Type {
                field: None,
                text: "Water Works 40.20 2026-03-09".into()
            })
        );
    }

    /// A desktop whose field reads as a text of four lines.
    struct Note(FakeDesktop);

    impl Desktop for Note {
        fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
            match command {
                Command::Read { .. } => Outcome::Value("Budget\nRent 900\nFood 300\nEnd".into()),
                _ => self.0.run(command, gate),
            }
        }

        fn context(&mut self, goal: &str) -> String {
            self.0.context(goal)
        }
    }

    #[test]
    fn an_answer_that_gives_a_text_where_the_goal_asks_how_many_is_told_once() {
        let script = "open \"Calculator\"\nread field\nsay \"The note has {1} lines.\"";
        let model = ScriptedModel::new(&[&[script], &["say \"The note has 4 lines.\""]]);
        let report = Driver::run(
            "How many lines does the note have?",
            &mut Note(FakeDesktop::calculator()),
            &model,
        );
        assert!(
            model.requests.borrow()[1]
                .last()
                .unwrap()
                .content
                .contains("{1} holds a text of 4 lines, and no number")
        );
        assert_eq!(report.outcome.unwrap(), "The note has 4 lines.");
        // A goal that asks what the text says gets the text.
        let model =
            ScriptedModel::new(&[&["open \"Calculator\"\nread field\nsay \"The note says {1}\""]]);
        let report = Driver::run(
            "What does the note say?",
            &mut Note(FakeDesktop::calculator()),
            &model,
        );
        assert_eq!(
            report.outcome.unwrap(),
            "The note says Budget\nRent 900\nFood 300\nEnd"
        );
    }

    /// A desktop with a second window that the lines never work in.
    struct TwoWindows {
        desktop: FakeDesktop,
        other: Option<&'static str>,
    }

    impl Desktop for TwoWindows {
        fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
            self.desktop.run(command, gate)
        }

        fn context(&mut self, goal: &str) -> String {
            self.desktop.context(goal)
        }

        fn left_out(&mut self, goal: &str) -> Option<String> {
            self.other
                .filter(|other| goal.contains(other))
                .map(str::to_owned)
        }

        fn left_of_every(&mut self, goal: &str) -> Option<(String, Vec<String>)> {
            goal.contains("every")
                .then(|| ("csv".to_owned(), vec!["stock.csv, 8 bytes".to_owned()]))
        }
    }

    #[test]
    fn an_answer_to_a_goal_for_every_thing_is_held_back_once_while_the_list_shows_more_of_the_kind()
    {
        let script = "open \"Calculator\"\nclick \"7\"\nsay \"Moved all\"";
        let model = ScriptedModel::new(&[&[script], &["say \"Moved all\""]]);
        let mut desktop = TwoWindows {
            desktop: FakeDesktop::calculator(),
            other: None,
        };
        let report = Driver::run("Move every .csv file", &mut desktop, &model);
        let requests = model.requests.borrow();
        let second = &requests[1].last().unwrap().content;
        assert!(second.contains("says \"csv\", and the list still shows 1 more rows that say it, in view or out of it: \"stock.csv, 8 bytes\""), "{second}");
        assert_eq!(report.outcome.unwrap(), "Moved all");
    }

    #[test]
    fn an_answer_is_held_back_once_when_no_line_ran_in_the_window_that_the_goal_names() {
        let script = "open \"Calculator\"\nclick \"7\"\nsay \"Sent it\"";
        let model = ScriptedModel::new(&[&[script], &["say \"Sent it\""]]);
        let mut desktop = TwoWindows {
            desktop: FakeDesktop::calculator(),
            other: Some("Messages"),
        };
        let report = Driver::run(
            "Press 7, then send the result in Messages",
            &mut desktop,
            &model,
        );
        let requests = model.requests.borrow();
        let second = &requests[1].last().unwrap().content;
        assert!(
            second.contains(
                "the goal names the window \"Messages\", and none of your lines ran in it"
            ),
            "{second}"
        );
        // Told once: the goal may ask for nothing there.
        assert_eq!(report.outcome.unwrap(), "Sent it");
        drop(requests);
        let model = ScriptedModel::new(&[&[script]]);
        let mut desktop = TwoWindows {
            desktop: FakeDesktop::calculator(),
            other: Some("Messages"),
        };
        assert_eq!(
            Driver::run("Press 7 in Calculator", &mut desktop, &model)
                .outcome
                .unwrap(),
            "Sent it"
        );
    }

    /// A desktop whose list keeps the row that the lines chose, whatever is pressed after it.
    struct Keeping {
        desktop: FakeDesktop,
        kept: Vec<String>,
        asked: usize,
        /// What the command for the row asks, up only once the row was looked for.
        question: Option<&'static str>,
    }

    impl Desktop for Keeping {
        fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
            self.desktop.run(command, gate)
        }

        fn context(&mut self, goal: &str) -> String {
            self.desktop.context(goal)
        }

        fn kept(&mut self) -> Vec<String> {
            self.asked += 1;
            std::mem::take(&mut self.kept)
        }

        fn obstacle(&mut self) -> Option<String> {
            self.question.filter(|_| self.asked > 0).map(str::to_owned)
        }
    }

    #[test]
    fn an_answer_that_something_was_deleted_is_held_back_when_the_command_for_the_row_asks_first() {
        let script = "open \"Calculator\"\nclick \"7\"\nsay \"Deleted the chat\"";
        let question = "app \"Chat\" sheet\n text \"Delete this chat?\"\n button \"Delete\"";
        let model = ScriptedModel::new(&[&[script], &["stop \"It asks first\""]]);
        let mut desktop = Keeping {
            desktop: FakeDesktop::calculator(),
            kept: Vec::new(),
            asked: 0,
            question: Some(question),
        };
        Driver::run("Delete the chat with Wang Lei", &mut desktop, &model);
        let requests = model.requests.borrow();
        let second = &requests[1].last().unwrap().content;
        assert!(
            second.contains("the app shows this now") && second.contains("Delete this chat?"),
            "{second}"
        );
    }

    #[test]
    fn an_answer_that_something_was_deleted_is_held_back_while_its_row_is_still_there() {
        let script = "open \"Calculator\"\nclick \"7\"\nsay \"Deleted todo.txt\"";
        let model = ScriptedModel::new(&[&[script], &["stop \"The button did not delete it\""]]);
        let mut desktop = Keeping {
            desktop: FakeDesktop::calculator(),
            kept: vec!["todo.txt, 2 KB".to_owned()],
            asked: 0,
            question: None,
        };
        let report = Driver::run("Delete todo.txt", &mut desktop, &model);
        assert!(
            matches!(report.outcome, Err(GaveUp::Declined { .. })),
            "{:?}",
            report.outcome
        );
        let requests = model.requests.borrow();
        let second = &requests[1].last().unwrap().content;
        assert!(
            second.contains(
                "the window still shows the row \"todo.txt, 2 KB\" that your lines chose"
            ) && second.contains("text \"Display\""),
            "{second}"
        );
        drop(requests);
        // Told once: the model may know better, and the row may be gone by then.
        let model = ScriptedModel::new(&[&[script], &["say \"Deleted todo.txt\""]]);
        let mut desktop = Keeping {
            desktop: FakeDesktop::calculator(),
            kept: vec!["todo.txt, 2 KB".to_owned()],
            asked: 0,
            question: None,
        };
        assert_eq!(
            Driver::run("Delete todo.txt", &mut desktop, &model)
                .outcome
                .unwrap(),
            "Deleted todo.txt"
        );
        // A goal that does not ask to delete is not held to this, and costs no look at the window.
        let model = ScriptedModel::new(&[&[script]]);
        let mut desktop = Keeping {
            desktop: FakeDesktop::calculator(),
            kept: vec!["todo.txt, 2 KB".to_owned()],
            asked: 0,
            question: None,
        };
        assert_eq!(
            Driver::run("Press 7 in Calculator", &mut desktop, &model)
                .outcome
                .unwrap(),
            "Deleted todo.txt"
        );
        assert_eq!(desktop.asked, 0);
    }

    fn second_message(goal: &str, script: &str) -> String {
        let model = ScriptedModel::new(&[&[script], &["stop \"no\""]]);
        let mut desktop = Deaf {
            desktop: FakeDesktop::calculator(),
            in_vain: false,
        };
        Driver::run(goal, &mut desktop, &model);
        model.requests.borrow()[1].last().unwrap().content.clone()
    }

    #[test]
    fn an_answer_after_a_press_that_showed_no_effect_is_held_back_once() {
        let goal = "Press 7 in Calculator";
        let script = "open \"Calculator\"\nclick \"7\"\nsay \"Pressed 7\"";
        // The model is told, and may still say that it is done: the window may show it.
        let model = ScriptedModel::new(&[&[script], &["say \"Pressed 7\""]]);
        let mut desktop = Deaf {
            desktop: FakeDesktop::calculator(),
            in_vain: false,
        };
        let report = Driver::run(goal, &mut desktop, &model);
        assert_eq!(report.outcome.as_ref().unwrap(), "Pressed 7");
        let requests = model.requests.borrow();
        let second = &requests[1].last().unwrap().content;
        assert!(
            second.contains("`click \"7\"` ran, and no control in the window changed after it")
                && second.contains("text \"Display\" = \"0\""),
            "{second}"
        );
        drop(requests);
        // Or it says that the goal is not done: the run ends without an answer.
        let model = ScriptedModel::new(&[&[script], &["stop \"The 7 key takes no press\""]]);
        let mut desktop = Deaf {
            desktop: FakeDesktop::calculator(),
            in_vain: false,
        };
        let report = Driver::run(goal, &mut desktop, &model);
        let gave_up = report.outcome.unwrap_err();
        assert!(
            matches!(&gave_up, GaveUp::Declined { reason, ran } if reason == "The 7 key takes no press" && ran.len() == 2),
            "{gave_up:?}"
        );
        assert!(
            gave_up
                .to_string()
                .starts_with("stopped, the goal is not done: The 7 key takes no press")
        );
        // A control that pays, sends or deletes shows what it did: the model is told so in other words.
        let script = "open \"Calculator\"\nclick \"7\"\nsay \"Pressed 7\"";
        assert!(
            second_message(goal, script)
                .contains("A control that saves or applies something may show nothing")
        );
        struct Named(Deaf);
        impl Desktop for Named {
            fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
                match command {
                    Command::Click { target } if target.name == "Pay" => {
                        self.0.in_vain = true;
                        Outcome::Done
                    }
                    _ => self.0.run(command, gate),
                }
            }
            fn context(&mut self, goal: &str) -> String {
                self.0.context(goal)
            }
            fn unseen(&mut self) -> Option<String> {
                self.0.unseen()
            }
        }
        let model = ScriptedModel::new(&[
            &["open \"Calculator\"\nclick button \"Pay\"\nsay \"Paid\""],
            &["stop \"Pay did nothing\""],
        ]);
        let mut desktop = Named(Deaf {
            desktop: FakeDesktop::calculator(),
            in_vain: false,
        });
        Driver::run("Pay the bill in Calculator", &mut desktop, &model);
        let told = model.requests.borrow()[1].last().unwrap().content.clone();
        assert!(
            told.contains("no sign that it did anything") && !told.contains("may show nothing"),
            "{told}"
        );
        // The same line once more is one more press without effect, and is told again.
        let model = ScriptedModel::new(&[
            &[script],
            &["click \"7\"\nsay \"Pressed 7\""],
            &["stop \"The 7 key takes no press\""],
        ]);
        let mut desktop = Deaf {
            desktop: FakeDesktop::calculator(),
            in_vain: false,
        };
        assert!(matches!(
            Driver::run(goal, &mut desktop, &model).outcome,
            Err(GaveUp::Declined { .. })
        ));
        assert_eq!(model.requests.borrow().len(), 3);
        // A press that shows its effect, and a press before other work, hold nothing back.
        let model =
            ScriptedModel::new(&[&["open \"Calculator\"\nclick \"All Clear\"\nsay \"Cleared\""]]);
        let mut desktop = Deaf {
            desktop: FakeDesktop::calculator(),
            in_vain: false,
        };
        assert_eq!(
            Driver::run("Clear Calculator", &mut desktop, &model)
                .outcome
                .unwrap(),
            "Cleared"
        );
        let model = ScriptedModel::new(&[&[
            "open \"Calculator\"\nclick \"7\"\ntype \"1+2=\"\nsay \"Done\"",
        ]]);
        let mut desktop = Deaf {
            desktop: FakeDesktop::calculator(),
            in_vain: false,
        };
        assert_eq!(
            Driver::run("Add 1 and 2 in Calculator", &mut desktop, &model)
                .outcome
                .unwrap(),
            "Done"
        );
    }

    #[test]
    fn a_dialog_that_was_open_before_the_goal_holds_no_answer_back() {
        let model = ScriptedModel::new(&[&[SUM]]);
        let mut desktop = Asking {
            desktop: FakeDesktop::calculator(),
            open: false,
            cleared: false,
            there_from_the_start: true,
        };
        // The window is open already: the first screen shows the dialog.
        let mut gate = |_: &Reach| None;
        desktop.desktop.run(
            &Command::Open {
                app: "Calculator".into(),
            },
            &mut gate,
        );
        let report = Driver::run(GOAL, &mut desktop, &model);
        assert_eq!(report.outcome.as_ref().unwrap(), "It is 46");
        assert_eq!(model.requests.borrow().len(), 1);
    }
}
