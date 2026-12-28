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

//! Tells the person what a goal does while it does it. The goal waits for none of this, and goes
//! on when nothing can be shown.
use crate::{
    cursor::{
        Host,
        activity::{Activity, Ending},
    },
    language::i18n_catalog::{activity as words, confirmation},
};
use cursor_overlay::CursorAction;
use maka_agent_facts::language::Language;
use maka_desktop_script::{
    desktop::{Act, Reach},
    script::{Command, Selector},
};
use std::{
    cell::{Cell, RefCell},
    sync::Arc,
};
use tokio::sync::mpsc;

/// A panel has one line of about 40 letters for a text.
const LONGEST: usize = 120;

pub(in crate::desktop) struct Show {
    language: Language,
    events: mpsc::UnboundedSender<Activity>,
    /// Where the goal worked last, so that the same place is told once.
    place: RefCell<Option<(String, Option<u32>)>>,
    over: Cell<bool>,
}

impl Show {
    pub(in crate::desktop) fn new(host: Arc<Host>, language: Language, goal: &str) -> Self {
        let (events, mut queue) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(activity) = queue.recv().await {
                if let Err(error) = host.show(activity).await {
                    tracing::warn!(%error, "a goal runs without being shown");
                    return;
                }
            }
        });
        let show = Self {
            language,
            events,
            place: RefCell::default(),
            over: Cell::default(),
        };
        show.tell(|language| Activity::Begin {
            title: words::working(language).into(),
            goal: short(goal),
            hint: words::how_to_stop(language).into(),
        });
        show
    }

    #[cfg(test)]
    pub(super) fn recorded() -> (Self, mpsc::UnboundedReceiver<Activity>) {
        let (events, shown) = mpsc::unbounded_channel();
        let show = Self {
            language: Language::default(),
            events,
            place: RefCell::default(),
            over: Cell::default(),
        };
        (show, shown)
    }

    fn tell(&self, activity: impl FnOnce(Language) -> Activity) {
        let _ = self.events.send(activity(self.language));
    }

    pub(super) fn think(&self) {
        self.tell(|language| Activity::Think {
            text: words::thinking(language).into(),
        });
    }

    /// The model has no room for a request, which the goal then makes again.
    pub(super) fn model_busy(&self) {
        self.tell(|language| Activity::Think {
            text: words::model_busy(language).into(),
        });
    }

    /// A check is up that only the person can pass.
    pub(super) fn hand_over(&self) {
        self.tell(|language| Activity::Think {
            text: words::your_turn(language).into(),
        });
    }

    pub(super) fn start(&self, command: &Command) {
        self.tell(|language| {
            let (verb, object) = said(command, language);
            Activity::Start {
                verb: verb.into(),
                object: short(&object),
            }
        });
    }

    pub(super) fn point(&self, reach: &Reach) {
        let Some((x, y)) = reach.at else { return };
        let action = match reach.act {
            Act::Open => CursorAction::App,
            Act::Click => CursorAction::Click,
            Act::Type | Act::Submit => CursorAction::Text,
            Act::Key => CursorAction::Key,
            Act::Scroll => CursorAction::Scroll,
        };
        self.tell(|_| Activity::Point { at: [x, y], action });
    }

    pub(super) fn settle(&self, done: bool) {
        self.tell(|_| Activity::Settle { done });
    }

    pub(super) fn focus(&self, app: &str, window: Option<u32>) {
        let place = Some((app.to_owned(), window));
        let mut last = self.place.borrow_mut();
        if *last != place {
            *last = place;
            self.tell(|language| Activity::Focus {
                title: words::working_in(language, app),
                window,
            });
        }
    }

    pub(super) fn end(&self, answer: Option<&String>, stopped: bool) {
        self.over.set(true);
        self.tell(|language| Activity::End {
            ending: if answer.is_some() {
                Ending::Done
            } else {
                Ending::Failed
            },
            title: match answer {
                Some(_) => words::done(language),
                None if stopped => words::stopped(language),
                None => words::not_done(language),
            }
            .into(),
            text: answer.map(|answer| short(answer)).unwrap_or_default(),
        });
    }
}

impl Drop for Show {
    /// A goal that ends on an error or a panic still takes its panel away.
    fn drop(&mut self) {
        if !self.over.get() {
            self.end(None, false);
        }
    }
}

fn short(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(LONGEST)
        .collect()
}

/// A line of the script in the words of the person.
fn said(command: &Command, language: Language) -> (&'static str, String) {
    let named = |target: &Selector| target.name.clone();
    match command {
        Command::Open { app } => (words::open(language), app.clone()),
        Command::Click { target } => (confirmation::click(language), named(target)),
        Command::Type { text, .. } => (words::type_text(language), text.trim().to_owned()),
        Command::Key { chord } => (confirmation::press(language), chord.clone()),
        Command::Menu { path, .. } => (words::choose(language), path.join(" › ")),
        Command::Context { target, path } => (
            words::choose(language),
            path.last().cloned().unwrap_or_else(|| named(target)),
        ),
        Command::Scroll { target, .. } => (
            words::scroll(language),
            target.as_ref().map(named).unwrap_or_default(),
        ),
        Command::Read { target, .. } | Command::Gather { target, .. } => (
            words::look(language),
            target.as_ref().map(named).unwrap_or_default(),
        ),
        Command::Find { text } => (words::look(language), text.clone()),
        Command::Wait { text, .. } => (words::wait(language), text.clone()),
        Command::Select { field, .. } => (
            words::select(language),
            field.as_ref().map(named).unwrap_or_default(),
        ),
        Command::Window { title, .. } => {
            (words::arrange(language), title.clone().unwrap_or_default())
        }
        Command::Say { text } => ("", text.clone()),
        Command::Stop { reason } => ("", reason.clone()),
    }
}
