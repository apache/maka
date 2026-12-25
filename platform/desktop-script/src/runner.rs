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
    ran: usize,
    held: Option<Duration>,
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
        if let Command::Say { text } = &command {
            let answer = match self.fill(text) {
                Ok(answer) => answer,
                Err(reason) => return self.fail(line, reason, String::new()),
            };
            self.transcript.push(format!("said: {answer}"));
            self.answer = Some(answer.clone());
            return Step::Said(answer);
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

    /// Puts read values in the places of `{1}`, `{2}`, ... A number without a read is an error:
    /// the text would reach the person or the app with the braces in it.
    fn fill(&self, text: &str) -> Result<String, String> {
        let mut out = String::new();
        let mut rest = text;
        while let Some(open) = rest.find('{') {
            let after = &rest[open + 1..];
            let digits = after.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 || !after[digits..].starts_with('}') {
                out.push_str(&rest[..=open]);
                rest = after;
                continue;
            }
            let slot = &after[..digits];
            let value = slot
                .parse::<usize>()
                .ok()
                .and_then(|n| self.reads.get(n.checked_sub(1)?));
            let Some(value) = value else {
                return Err(format!(
                    "there is no {{{slot}}}: {} values were read so far. Read the value first, or leave {{{slot}}} out",
                    self.reads.len()
                ));
            };
            out.push_str(&rest[..open]);
            out.push_str(value);
            rest = &after[digits + 1..];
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
