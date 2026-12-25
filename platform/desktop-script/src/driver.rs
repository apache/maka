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

use crate::desktop::{Desktop, Gate};
use crate::guard;
use crate::model::{Message, Model, ModelError, Role};
use crate::prompt;
use crate::runner::{Runner, Step};
use crate::script::{Command, LineSplitter, parse_line};

const MAX_ROUNDS: usize = 10;
/// Stands in the model's view for a text that names the person or the machine.
const HIDDEN: &str = "(hidden)";

#[derive(Debug)]
pub enum GaveUp {
    /// The goal was not done after the last round.
    OutOfRounds,
    Model(ModelError),
    /// A line would have committed something that the person did not ask for.
    Withheld {
        line: String,
        reason: String,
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
            Self::Model(error) => write!(f, "gave up: {error}"),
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
            Self::OutOfRounds | Self::Withheld { .. } | Self::Stopped { .. } => None,
            Self::Model(error) => Some(error),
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

fn status(line: &Line) -> String {
    let status = match &line.step {
        Step::Read { slot, value } => format!("{} -> {{{slot}}} = {value:?}", line.text),
        Step::Failed { reason, .. } => format!("{} -> failed: {reason}", line.text),
        Step::Outline(_) => format!("{} -> outline", line.text),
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
    pub(crate) withheld: Option<GaveUp>,
    watch: &'a mut dyn FnMut(&Line),
    /// The host's say on what a line reaches: a reason stops the goal before the line acts.
    gate: &'a mut Gate<'a>,
}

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
        model.warm();
        let gave_up = self.converse(model).err();
        self.report(gave_up)
    }

    pub(crate) fn converse(&mut self, model: &dyn Model) -> Result<(), GaveUp> {
        if let Some(withheld) = self.withheld.take() {
            return Err(withheld);
        }
        let mut messages = vec![Message {
            role: Role::System,
            content: prompt::system(),
        }];
        let personal = self.desktop.personal();
        let mut reported = 0;
        let mut cut_off = None;
        let mut asked_again = false;
        for round in 1..=MAX_ROUNDS {
            let content = self.message(reported, round, cut_off.take());
            let content = personal
                .iter()
                .fold(content, |content, text| content.replace(text, HIDDEN));
            messages.push(Message {
                role: Role::User,
                content,
            });
            reported = self.lines.len();
            self.runner.resume();
            cut_off = match self.ask(model, &messages, round) {
                Ok(()) => None,
                Err(ModelError::TooLong) => Some("Your reply was too long and was cut off."),
                // The lines that ran stay as they are; the model is told of them, as after a line
                // that failed, and writes only the rest.
                Err(error) if error.may_pass() && !asked_again => {
                    asked_again = true;
                    self.warnings.push(format!(
                        "{error}; asked the model once more, after {} lines had run",
                        self.lines.len()
                    ));
                    Some("Your reply broke off before it was complete.")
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
                });
            }
        }
        Err(GaveUp::OutOfRounds)
    }

    /// What the model reads before it writes: the goal and the screen at first, later what became
    /// of the lines since `reported`.
    fn message(&mut self, reported: usize, round: usize, cut_off: Option<&str>) -> String {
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
                            | Command::Wait { .. }
                            | Command::Say { .. }
                    )
                )
            });
            let unchanged = matches!(lines.last().map(|line| &line.step), Some(Step::Outline(outline)) if acted && self.shown.contains(outline.trim()));
            let advice = if unchanged {
                "The window shows what it showed before these lines: they changed nothing. Do not write them again; reach the goal another way, such as a menu command."
            } else {
                "A line that ran has had its effect: do not do it again. If the goal is reached, write only the say line."
            };
            parts.push(format!(
                "What became of the lines so far:\n{}\n{advice}",
                statuses.join("\n")
            ));
        }
        let has_lines = !lines.is_empty();
        if screen.trim().is_empty() {
            screen = self.desktop.context(self.goal);
            self.see(&screen);
        }
        parts.push(prompt::screen(&screen));
        self.shown = screen;
        if let Some(cut_off) = cut_off {
            parts.push(cut_off.into());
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
        // The answer was written before anyone saw this sheet or dialog.
        let obstacle = match command {
            Some(Command::Say { .. }) if self.runner.ran() > 0 => {
                self.desktop.obstacle().filter(|outline| {
                    !outline
                        .lines()
                        .next()
                        .is_some_and(|head| self.seen.lines().any(|line| line == head))
                })
            }
            _ => None,
        };
        let step = match (withheld, obstacle) {
            (Some(reason), _) => {
                self.withheld = Some(GaveUp::Withheld {
                    line: text.trim().to_owned(),
                    reason: reason.clone(),
                });
                self.runner.refuse(text, reason, String::new())
            }
            (None, Some(outline)) => self.runner.refuse(
                text,
                "the app shows this now, and the goal is not done until it is dealt with".into(),
                outline,
            ),
            (None, None) => self.runner.line(self.desktop, text, self.gate),
        };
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
        }
        match &step {
            Step::Skipped => return step,
            Step::Read { value, .. } => self.see(&format!("= {value:?}")),
            Step::Outline(screen) | Step::Failed { nearby: screen, .. } => self.see(screen),
            Step::Ran | Step::Said(_) => {}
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
    }
}
