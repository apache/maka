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

//! A desktop in memory, for tests of the runner, the driver and the servers. It knows one app,
//! a calculator that adds, and records every command it was given. Next to it, a model with fixed
//! replies.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Instant;

use crate::desktop::{Act, Desktop, Gate, Outcome, Reach};
use crate::guard;
use crate::model::{Message, Model, ModelError, Piece, Pieces};
use crate::script::Command;

pub struct FakeDesktop {
    pub commands: Vec<Command>,
    pub prepared: Vec<String>,
    open: bool,
    display: String,
    /// A dialog that is open over the window, as its outline.
    pub dialog: Option<String>,
}

impl FakeDesktop {
    pub fn calculator() -> Self {
        Self {
            commands: Vec::new(),
            prepared: Vec::new(),
            open: false,
            display: "0".into(),
            dialog: None,
        }
    }

    /// What a command that this desktop can run is about to change.
    fn reach(&self, command: &Command) -> Option<Reach> {
        let control = |act, role: &str, name: &str| Reach {
            role: role.into(),
            name: name.into(),
            ..Reach::app(act, "Calculator")
        };
        match command {
            Command::Open { app } if app == "Calculator" && !self.open => {
                Some(Reach::app(Act::Open, app))
            }
            _ if !self.open => None,
            Command::Type { field: None, text } if text.ends_with('\n') => {
                Some(control(Act::Submit, "AXWindow", "Calculator"))
            }
            Command::Type { field: None, .. } => Some(control(Act::Type, "AXWindow", "Calculator")),
            Command::Click { target } if matches!(target.name.as_str(), "All Clear" | "7") => {
                Some(control(Act::Click, "AXButton", &target.name))
            }
            Command::Key { chord } => Some(Reach {
                keys: chord.clone(),
                ..control(Act::Key, "AXWindow", "Calculator")
            }),
            _ => None,
        }
    }

    fn outline(&self) -> String {
        format!(
            "app \"Calculator\" window \"Calculator\"\n button \"All Clear\"\n button \"7\"\n text \"Display\" = {:?}",
            self.display
        )
    }
}

impl Desktop for FakeDesktop {
    fn open_dialog(&mut self) -> Option<String> {
        self.dialog.clone()
    }

    fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
        if let Some(reason) = self.reach(command).and_then(|reach| gate(&reach)) {
            return Outcome::Withheld { reason };
        }
        self.commands.push(command.clone());
        match command {
            Command::Open { app } if app == "Calculator" => {
                self.open = true;
                Outcome::Done
            }
            Command::Open { app } => Outcome::Failed {
                reason: format!("no app named {app}"),
                nearby: String::new(),
            },
            _ if !self.open => Outcome::Failed {
                reason: "no app is open".into(),
                nearby: String::new(),
            },
            Command::Type { field: None, text } => {
                // "12+34=" shows 46; anything else shows what was typed.
                let sum = text.strip_suffix('=').and_then(|sum| {
                    sum.split('+')
                        .map(|part| part.trim().parse::<i64>().ok())
                        .sum::<Option<i64>>()
                });
                self.display = sum.map_or_else(|| text.clone(), |sum| sum.to_string());
                Outcome::Done
            }
            Command::Click { target } if target.name == "All Clear" => {
                self.display = "0".into();
                Outcome::Done
            }
            Command::Click { target } if target.name == "7" => Outcome::Done,
            Command::Read {
                target: Some(target),
                ..
            } if target.name == "Display" => Outcome::Value(self.display.clone()),
            Command::Read { target: None, .. } => Outcome::Outline(self.outline()),
            Command::Wait { text, .. } if *text == self.display => Outcome::Done,
            Command::Key { .. } => Outcome::Done,
            other => Outcome::Failed {
                reason: format!("nothing here matches {other:?}"),
                nearby: self.outline(),
            },
        }
    }

    fn only_opens(&mut self, goal: &str) -> Option<String> {
        guard::only_opens(goal, &["Calculator", "计算器"]).then(|| "Calculator".into())
    }

    fn context(&mut self, _goal: &str) -> String {
        if self.open {
            self.outline()
        } else {
            "open apps: Finder".into()
        }
    }

    fn prepare(&mut self, goal: &str, _gate: &mut Gate) -> Option<String> {
        self.prepared.push(goal.to_owned());
        let goal = goal.to_lowercase();
        if goal.contains("calculator") || goal.contains("计算器") {
            self.open = true;
        }
        None
    }
}

/// A model whose replies are fixed lists of pieces. It keeps the messages of every request and
/// counts the pieces that were taken from it.
#[derive(Default)]
pub struct ScriptedModel {
    replies: RefCell<VecDeque<Vec<String>>>,
    pub requests: RefCell<Vec<Vec<Message>>>,
    pub taken: Rc<Cell<usize>>,
}

impl ScriptedModel {
    pub fn new(replies: &[&[&str]]) -> Self {
        let replies = replies
            .iter()
            .map(|pieces| pieces.iter().map(|&piece| piece.to_owned()).collect())
            .collect();
        Self {
            replies: RefCell::new(replies),
            ..Self::default()
        }
    }
}

impl Model for ScriptedModel {
    fn stream(&self, messages: &[Message]) -> Pieces {
        self.requests.borrow_mut().push(messages.to_vec());
        let taken = self.taken.clone();
        match self.replies.borrow_mut().pop_front() {
            Some(reply) => Box::new(reply.into_iter().map(move |text| {
                taken.set(taken.get() + 1);
                Ok(Piece {
                    text,
                    at: Instant::now(),
                })
            })),
            None => Box::new(std::iter::once(Err(ModelError::Reply(
                "no reply left".into(),
            )))),
        }
    }
}
