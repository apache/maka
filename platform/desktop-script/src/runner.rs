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

//! Runs a script line by line against a desktop and keeps the transcript that goes back to the
//! model or the caller.

use std::time::Duration;

use crate::compute::{self, Mark};
use crate::desktop::{Desktop, Gate, Outcome};
use crate::script::{Command, parse_line};

/// What became of one line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// A blank line, a comment or a Markdown fence.
    Skipped,
    Ran,
    /// A read; `slot` is the number that `{slot}` refers to.
    Read {
        slot: usize,
        value: String,
    },
    Outline(String),
    /// `say`: the script is over and this is the answer, with `{n}` filled in.
    Said(String),
    /// Not a line of the script: what the engine tells the person while the goal runs.
    Notice(String),
    /// The script stops here. Lines after it do not run.
    Failed {
        line: String,
        reason: String,
        nearby: String,
    },
}

#[derive(Default)]
pub struct Runner {
    reads: Vec<String>,
    transcript: Vec<String>,
    answer: Option<String>,
    failed: bool,
    withheld: Option<String>,
    declined: Option<String>,
    ran: usize,
    held: Option<Duration>,
    /// Why a line was refused that the person's words rule out. After it no line acts.
    ruled_out: Option<String>,
}

/// What a read adds to a line of a drawn window that stands at the right side.
pub const AT_THE_RIGHT: &str = " (at the right)";
/// What a read adds to a line that is too small to be read surely.
pub const SMALL_PRINT: &str = " (small print, may be misread)";

/// An answer in the words of the person, without the marks that reads carry for the model.
fn for_the_person(answer: &str) -> String {
    let answer = answer.replace(AT_THE_RIGHT, "");
    let chinese = answer
        .chars()
        .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
    match chinese {
        true => answer.replace(SMALL_PRINT, "（字太小，可能认错）"),
        false => answer,
    }
}

impl Runner {
    pub fn new() -> Self {
        Self::default()
    }

    /// True once the script said its answer or a line failed. Further lines are ignored.
    pub fn is_over(&self) -> bool {
        self.answer.is_some() || self.failed
    }

    pub fn answer(&self) -> Option<&str> {
        self.answer.as_deref()
    }

    pub fn failed(&self) -> bool {
        self.failed
    }

    /// Lets a script go on after a failed line, with the read results it has so far.
    pub fn resume(&mut self) {
        self.failed = false;
    }

    /// Why the desktop withheld the last line, once: the script must not go on by another way.
    pub fn take_withheld(&mut self) -> Option<String> {
        self.withheld.take()
    }

    /// Why the script said that the goal is not done, once.
    pub fn take_declined(&mut self) -> Option<String> {
        self.declined.take()
    }

    /// The number of commands that ran.
    pub fn ran(&self) -> usize {
        self.ran
    }

    pub fn reads(&self) -> &[String] {
        &self.reads
    }

    /// How long the last line waited for the person, who was using the app.
    pub fn held(&self) -> Option<Duration> {
        self.held
    }

    /// Runs one line. Call it for each line as it arrives. `gate` is the host's say on what the
    /// line reaches.
    pub fn line(&mut self, desktop: &mut dyn Desktop, line: &str, gate: &mut Gate) -> Step {
        self.held = None;
        if self.is_over() {
            return Step::Skipped;
        }
        let command = match parse_line(line) {
            Ok(None) => return Step::Skipped,
            Ok(Some(command)) => command,
            Err(error) => return self.fail(line, error.to_string(), String::new()),
        };
        if let Command::Type { text, .. } = &command
            && let Some(n) = self.empty_read_in(text)
        {
            // A field that gets the text of an empty read gets nothing, and the line would count as typed.
            let reason = format!(
                "{{{n}}} is empty: the read found no text there, so nothing was typed. Read the element that shows the value, and not the field that is to be filled. A read of a row gives every cell of the row: where one cell is wanted, type its text as the row shows it"
            );
            return self.fail(line, reason, String::new());
        }
        if let Command::Say { text } = &command {
            // An answer around a value that is empty tells the person nothing, whatever its words.
            if let Some(n) = self.empty_read_in(text) {
                let reason = format!(
                    "{{{n}}} is empty: the read found no text there, so this is no answer. If the goal asks to do something, do what is still needed and say that it is done; if it asks for a value, read the element that shows it"
                );
                return self.fail(line, reason, String::new());
            }
            let answer = match self.fill(text) {
                Ok(answer) => for_the_person(&answer),
                Err(reason) => return self.fail(line, reason, String::new()),
            };
            desktop.settle();
            self.transcript.push(format!("said: {answer}"));
            self.answer = Some(answer.clone());
            return Step::Said(answer);
        }
        if let Command::Stop { reason } = &command {
            let reason = match self.fill(reason) {
                Ok(reason) => reason,
                Err(reason) => return self.fail(line, reason, String::new()),
            };
            desktop.settle();
            self.declined = Some(reason.clone());
            return self.fail(line, reason, String::new());
        }
        if let Some(reason) = self.ruled_out.clone().filter(|_| !command.is_read_only()) {
            let reason = format!("{reason}. After that refusal no line acts for this goal");
            self.withheld = Some(reason.clone());
            return self.fail(line, reason, String::new());
        }
        let command = match command {
            Command::Type { field, text } => match self.fill(&text) {
                Ok(text) => Command::Type { field, text },
                Err(reason) => return self.fail(line, reason, String::new()),
            },
            other => other,
        };
        let outcome = desktop.run(&command, gate);
        self.held = desktop.held();
        if let Some(held) = self.held {
            self.transcript.push(format!(
                "`{}` waited {:.1} seconds for the person, who was using the app",
                line.trim(),
                held.as_secs_f64()
            ));
        }
        match outcome {
            Outcome::Done => {
                self.ran += 1;
                Step::Ran
            }
            Outcome::Value(value) => {
                self.ran += 1;
                self.reads.push(value.clone());
                let slot = self.reads.len();
                self.transcript.push(format!("{{{slot}}} = {value:?}"));
                Step::Read { slot, value }
            }
            Outcome::Outline(outline) => {
                self.ran += 1;
                self.transcript.push(outline.clone());
                Step::Outline(outline)
            }
            Outcome::Failed { reason, nearby } => self.fail(line, reason, nearby),
            Outcome::Withheld { reason } => {
                self.withheld = Some(reason.clone());
                self.fail(line, reason, String::new())
            }
            Outcome::RuledOut { reason } => {
                self.ruled_out = Some(reason.clone());
                let told = format!(
                    "{reason}. It was not pressed, and no further line acts for this goal. If what the goal asks for is done without this press, write the say line and tell what was left undone on purpose; if it is not, end with stop"
                );
                self.fail(line, told, String::new())
            }
        }
    }

    /// Ends the script before a line that must not run.
    pub fn refuse(&mut self, line: &str, reason: String, nearby: String) -> Step {
        self.held = None;
        self.fail(line, reason, nearby)
    }

    /// Runs a whole script for a caller with no say of its own.
    pub fn script(&mut self, desktop: &mut dyn Desktop, script: &str) -> Vec<Step> {
        script
            .lines()
            .map(|line| self.line(desktop, line, &mut |_| None))
            .collect()
    }

    /// What the caller reads afterwards: read results, outlines, the failure if any, the answer.
    /// Lines that simply ran are counted, not listed.
    pub fn transcript(&self) -> String {
        let mut out = self.transcript.join("\n");
        if !self.failed && self.answer.is_none() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!("ok, {} commands ran", self.ran));
        }
        out
    }

    fn fail(&mut self, line: &str, reason: String, nearby: String) -> Step {
        self.failed = true;
        let line = line.trim().to_owned();
        let mut entry = format!("stopped at `{line}` after {} commands: {reason}", self.ran);
        if !nearby.is_empty() {
            entry.push('\n');
            entry.push_str(&nearby);
        }
        self.transcript.push(entry);
        Step::Failed {
            line,
            reason,
            nearby,
        }
    }

    /// The first `{n}` in a text whose read found nothing.
    fn empty_read_in(&self, text: &str) -> Option<usize> {
        (1..=self.reads.len())
            .find(|n| self.reads[n - 1].trim().is_empty() && text.contains(&format!("{{{n}}}")))
    }

    /// A text with the read values in the places of its `{n}`, when it has such places and each
    /// has its read.
    pub fn with_reads(&self, text: &str) -> Option<String> {
        text.contains('{').then(|| self.fill(text).ok()).flatten()
    }

    /// The first `{n}` in a text whose read took a text of several lines, with their count.
    pub fn whole_text_in(&self, text: &str) -> Option<(usize, usize)> {
        let lines = |n: usize| {
            self.reads[n - 1]
                .lines()
                .filter(|line| !line.trim().is_empty())
                .count()
        };
        (1..=self.reads.len())
            .find(|&n| lines(n) > 1 && text.contains(&format!("{{{n}}}")))
            .map(|n| (n, lines(n)))
    }

    /// Puts read values in the places of `{1}`, `{2}`, ..., and the result in the place of an
    /// expression over them, as `{1+2}`. A number without a read is an error: the text would
    /// reach the person or the app with the braces in it.
    fn fill(&self, text: &str) -> Result<String, String> {
        let mut out = String::new();
        let mut rest = text;
        while let Some(open) = rest.find('{') {
            let after = &rest[open + 1..];
            let Some((mark, length)) = compute::mark(after) else {
                out.push_str(&rest[..=open]);
                rest = after;
                continue;
            };
            out.push_str(&rest[..open]);
            match mark {
                Mark::Slot(slot) => {
                    let Some(value) = slot.checked_sub(1).and_then(|at| self.reads.get(at)) else {
                        return Err(format!(
                            "there is no {{{slot}}}: {} values were read so far. Read the value first, or leave {{{slot}}} out",
                            self.reads.len()
                        ));
                    };
                    out.push_str(value);
                }
                Mark::Sum(expression) => out.push_str(&compute::evaluate(expression, &self.reads)?),
            }
            rest = &after[length..];
        }
        out.push_str(rest);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeDesktop;

    #[test]
    fn runs_reads_and_answers() {
        let mut desktop = FakeDesktop::calculator();
        let mut runner = Runner::new();
        let steps = runner.script(&mut desktop, "open \"Calculator\"\ntype \"12+34=\"\nread \"Display\"\nsay \"It is {1}\"\nclick \"7\"");
        assert_eq!(
            steps[2],
            Step::Read {
                slot: 1,
                value: "46".into()
            }
        );
        assert_eq!(steps[3], Step::Said("It is 46".into()));
        assert_eq!(steps[4], Step::Skipped);
        assert_eq!(runner.answer(), Some("It is 46"));
        assert_eq!(runner.ran(), 3);
    }

    #[test]
    fn a_script_that_says_the_goal_is_not_done_ends_without_an_answer() {
        let mut desktop = FakeDesktop::calculator();
        let mut runner = Runner::new();
        let steps = runner.script(&mut desktop, "open \"Calculator\"\nread \"Display\"\nstop \"It shows {1}, and no key changes it\"\nsay \"Done\"");
        assert!(
            matches!(&steps[2], Step::Failed { reason, .. } if reason == "It shows 0, and no key changes it")
        );
        assert_eq!(steps[3], Step::Skipped);
        assert_eq!(runner.answer(), None);
        assert_eq!(
            runner.take_declined().as_deref(),
            Some("It shows 0, and no key changes it")
        );
        assert_eq!(runner.take_declined(), None);
    }

    #[test]
    fn a_number_without_a_read_stops_the_script() {
        let mut desktop = FakeDesktop::calculator();
        let mut runner = Runner::new();
        let steps = runner.script(
            &mut desktop,
            "open \"Calculator\"\nread \"Display\"\nsay \"{1} and {2}\"",
        );
        assert!(matches!(&steps[2], Step::Failed { reason, .. } if reason.contains("no {2}")));
        assert_eq!(runner.answer(), None);
        let mut runner = Runner::new();
        runner.script(&mut desktop, "read \"Display\"\nsay \"{1}{1} {x} {\"");
        assert_eq!(runner.answer(), Some("00 {x} {"));
    }

    #[test]
    fn a_line_computes_with_read_values_and_types_or_says_the_result() {
        let mut desktop = FakeDesktop::calculator();
        let mut runner = Runner::new();
        runner
            .reads
            .extend(["12".to_owned(), "36".to_owned(), "58".to_owned()]);
        let steps = runner.script(&mut desktop, "open \"Calculator\"\ntype \"{1+2+3}\"\nsay \"The sum of {1}, {2} and {3} is {1+2+3}.\"");
        assert_eq!(
            desktop.commands.last(),
            Some(&Command::Type {
                field: None,
                text: "106".into()
            })
        );
        assert_eq!(
            steps[2],
            Step::Said("The sum of 12, 36 and 58 is 106.".into())
        );
        // A constant without a decimal point is taken for a read, and the line says so.
        let mut runner = Runner::new();
        runner.reads.push("12".to_owned());
        let steps = runner.script(&mut desktop, "type \"{1*6}\"");
        assert!(
            matches!(&steps[0], Step::Failed { reason, .. } if reason.contains("there is no {6}") && reason.contains("6.0")),
            "{steps:?}"
        );
    }

    #[test]
    fn after_a_press_that_the_persons_words_rule_out_the_script_may_answer_and_no_line_acts() {
        struct Ruling(FakeDesktop);
        impl Desktop for Ruling {
            fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
                match command {
                    Command::Click { target } if target.name == "Pay" => Outcome::RuledOut {
                        reason: "button \"Pay\": the request says not to pay".into(),
                    },
                    _ => self.0.run(command, gate),
                }
            }
            fn context(&mut self, goal: &str) -> String {
                self.0.context(goal)
            }
        }
        // The answer still counts: the lines before the refusal may have reached the goal.
        let mut desktop = Ruling(FakeDesktop::calculator());
        let mut runner = Runner::new();
        runner.line(&mut desktop, "open \"Calculator\"", &mut |_| None);
        let step = runner.line(&mut desktop, "click button \"Pay\"", &mut |_| None);
        assert!(
            matches!(&step, Step::Failed { reason, .. } if reason.contains("says not to pay") && reason.contains("no further line acts")),
            "{step:?}"
        );
        assert_eq!(runner.take_withheld(), None);
        runner.resume();
        assert!(matches!(
            runner.line(&mut desktop, "read \"Display\"", &mut |_| None),
            Step::Read { .. }
        ));
        assert_eq!(
            runner.line(
                &mut desktop,
                "say \"Cancelled, and nothing was paid.\"",
                &mut |_| None
            ),
            Step::Said("Cancelled, and nothing was paid.".into())
        );
        // A line that acts after the refusal ends the goal, whatever it presses.
        let mut desktop = Ruling(FakeDesktop::calculator());
        let mut runner = Runner::new();
        runner.line(&mut desktop, "open \"Calculator\"", &mut |_| None);
        runner.line(&mut desktop, "click button \"Pay\"", &mut |_| None);
        runner.resume();
        let before = desktop.0.commands.len();
        assert!(matches!(
            runner.line(&mut desktop, "type \"1\"", &mut |_| None),
            Step::Failed { .. }
        ));
        assert_eq!(desktop.0.commands.len(), before);
        assert!(
            runner
                .take_withheld()
                .is_some_and(|reason| reason.contains("says not to pay"))
        );
    }

    #[test]
    fn a_desktop_takes_the_steps_that_it_put_off_before_the_script_answers_or_stops() {
        struct Putting(FakeDesktop, usize);
        impl Desktop for Putting {
            fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
                self.0.run(command, gate)
            }
            fn context(&mut self, goal: &str) -> String {
                self.0.context(goal)
            }
            fn settle(&mut self) {
                self.1 += 1;
            }
        }
        let mut desktop = Putting(FakeDesktop::calculator(), 0);
        let mut runner = Runner::new();
        runner.line(&mut desktop, "open \"Calculator\"", &mut |_| None);
        runner.line(&mut desktop, "read \"Display\"", &mut |_| None);
        assert_eq!(desktop.1, 0);
        runner.line(&mut desktop, "say \"It shows {1}\"", &mut |_| None);
        assert_eq!(desktop.1, 1);
        let mut runner = Runner::new();
        runner.line(&mut desktop, "stop \"no more\"", &mut |_| None);
        assert_eq!(desktop.1, 2);
    }

    #[test]
    fn the_text_of_an_empty_read_is_not_typed_and_a_read_of_several_lines_is_known() {
        let mut runner = Runner::new();
        runner.reads = vec![
            String::new(),
            "first line\nsecond line\n".to_owned(),
            "one line\n".to_owned(),
        ];
        let mut desktop = FakeDesktop::calculator();
        runner.line(&mut desktop, "open \"Calculator\"", &mut |_| None);
        let Step::Failed { reason, .. } = runner.line(&mut desktop, "type \"{1}\"", &mut |_| None)
        else {
            panic!("the empty read was typed")
        };
        assert!(
            reason.contains("{1} is empty") && reason.contains("nothing was typed"),
            "{reason}"
        );
        assert_eq!(runner.whole_text_in("{2}"), Some((2, 2)));
        assert_eq!(runner.whole_text_in("{3} and {1}"), None);
    }

    #[test]
    fn an_answer_around_an_empty_read_is_no_answer() {
        let mut desktop = FakeDesktop::calculator();
        let mut runner = Runner::new();
        runner.reads.push("  ".into());
        let steps = runner.script(&mut desktop, "say \"The next value I read is {1}.\"");
        assert!(
            matches!(&steps[0], Step::Failed { reason, .. } if reason.contains("{1} is empty"))
        );
        assert_eq!(runner.answer(), None);
        let mut runner = Runner::new();
        runner.reads.push(String::new());
        runner.script(&mut desktop, "say \"Done\"");
        assert_eq!(runner.answer(), Some("Done"));
    }

    #[test]
    fn stops_at_the_first_failure_and_says_what_was_there() {
        let mut desktop = FakeDesktop::calculator();
        let mut runner = Runner::new();
        let steps = runner.script(
            &mut desktop,
            "open \"Calculator\"\nclick \"Nope\"\ntype \"1\"",
        );
        assert!(matches!(&steps[1], Step::Failed { line, .. } if line == "click \"Nope\""));
        assert_eq!(steps[2], Step::Skipped);
        assert!(runner.failed());
        assert!(
            runner
                .transcript()
                .contains("stopped at `click \"Nope\"` after 1 commands")
        );
        assert!(runner.transcript().contains("Display"));
    }

    #[test]
    fn a_line_that_does_not_parse_stops_the_script() {
        let mut desktop = FakeDesktop::calculator();
        let mut runner = Runner::new();
        assert!(matches!(
            runner.line(&mut desktop, "fly away", &mut |_| None),
            Step::Failed { .. }
        ));
        assert!(runner.is_over());
    }
}
