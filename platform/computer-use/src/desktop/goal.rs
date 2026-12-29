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

//! A whole goal on the desktop: the script engine asks the model for a short script and runs
//! each line as it arrives.
mod show;

use super::{failed, steps};
use crate::{Completion, Decision, Evidence, Prompt, Safety, Turn};
use maka_agent_facts::{model::ModelFinishReason, tools::ToolError};
use maka_desktop_script::{
    desktop::{Act, Desktop, Gate, Outcome, Reach, Stopped, Wall},
    driver::{Driver, GaveUp, Line},
    macos::MacDesktop,
    model::{MAX_TOKENS, Message, Model, ModelError, Piece, Pieces, Role},
    runner::Step,
    script::{Command, Selector},
};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    num::NonZeroU32,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex, OnceLock, mpsc},
    time::{Duration, Instant},
};
use tokio::{
    runtime::Handle,
    sync::{MutexGuard, oneshot},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

pub(super) use show::Show;

pub(super) struct Job {
    pub goal: String,
    pub model: Arc<dyn Completion>,
    pub safety: Arc<dyn Safety>,
    /// The token of the whole call. Safety and the model watch it, so an emergency cancels it.
    pub cancel: CancellationToken,
    pub runtime: Handle,
    pub replies: TaskTracker,
    pub show: Show,
}

/// The one input device of this Mac, which steps of any Session take for each batch of input. A
/// goal holds it from its first line to its answer.
pub(super) struct Device {
    _held: MutexGuard<'static, ()>,
}

impl Device {
    /// Waits for the device. `None` says that the call was cancelled first.
    pub(super) async fn take(cancel: &CancellationToken) -> Option<Self> {
        tokio::select! {
            biased;
            () = cancel.cancelled() => None,
            _held = steps::DEVICE.lock() => Some(Self { _held }),
        }
    }
}

struct Order {
    job: Job,
    session: Arc<Mutex<steps::Desktop>>,
    device: Device,
    done: oneshot::Sender<Result<Value, ToolError>>,
}

// platform-macos marks the events it posts with this value in the event source's user data, and
// its double-Escape listener skips exactly that value. The constant is private to that crate:
// when the pinned cua revision changes it, this copy must change with it, or the Escape key of a
// script line counts as the person's.
const HOST_MARK: i64 = i64::from_be_bytes(*b"maka-cua");

// Accessibility objects stay on the thread that made them, and each `MacDesktop` leaves a
// run-loop thread behind for the life of the process: one thread owns the only one.
pub(super) fn submit(
    job: Job,
    session: Arc<Mutex<steps::Desktop>>,
    device: Device,
) -> Result<oneshot::Receiver<Result<Value, ToolError>>, ToolError> {
    static WORKER: OnceLock<mpsc::Sender<Order>> = OnceLock::new();
    let (done, result) = oneshot::channel();
    WORKER
        .get_or_init(|| {
            let (orders, queue) = mpsc::channel::<Order>();
            std::thread::Builder::new()
                .name("maka-desktop-goal".into())
                .spawn(move || {
                    crate::macos::ensure_background_process();
                    let mut desktop = MacDesktop::marking(HOST_MARK);
                    for order in queue {
                        let result = guarded(&order.job, &mut desktop, || listen(&order.session));
                        drop(order.device);
                        let _ = order.done.send(result);
                    }
                })
                .expect("spawn the desktop goal thread");
            orders
        })
        .send(Order {
            job,
            session,
            device,
            done,
        })
        .map_err(|_| failed("The desktop goal worker stopped"))?;
    Ok(result)
}

/// The reply to a goal that was cancelled before its first line.
pub(super) fn cancelled() -> Value {
    json!({
        "executed": 0,
        "stop": {"reason": End::Cancelled.reason(), "nextStep": 0},
        "results": [],
        "elements": [],
        "error": null,
    })
}

/// Starts the double-Escape listener of the Session and gives its answer as a question that any
/// thread may ask. A Session whose state a panic left behind counts as stopped.
fn listen(session: &Arc<Mutex<steps::Desktop>>) -> Result<Stopped, ToolError> {
    session
        .lock()
        .map_err(|_| failed("The desktop state is unusable after a panic"))?
        .listen()?;
    let session = session.clone();
    Ok(Arc::new(move || {
        session
            .lock()
            .map_or(true, |desktop| desktop.emergency_stopped())
    }))
}

/// Runs a goal. A panic ends this goal only: the worker and its desktop serve the next one.
fn guarded(
    job: &Job,
    desktop: &mut dyn Desktop,
    listen: impl FnOnce() -> Result<Stopped, ToolError>,
) -> Result<Value, ToolError> {
    catch_unwind(AssertUnwindSafe(|| run(job, &mut *desktop, listen()?))).unwrap_or_else(|_| {
        let _ = catch_unwind(AssertUnwindSafe(|| desktop.rest()));
        Err(failed("The desktop goal stopped on an internal error"))
    })
}

struct Replies<'a> {
    job: &'a Job,
    stopped: &'a Stopped,
    round: Cell<u32>,
}

struct Reply {
    pieces: mpsc::Receiver<Option<Result<Piece, ModelError>>>,
    stopped: Stopped,
}

impl Iterator for Reply {
    type Item = Result<Piece, ModelError>;
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            match self.pieces.recv_timeout(POLL) {
                Ok(piece) => return piece,
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                Err(mpsc::RecvTimeoutError::Timeout) if (self.stopped)() => {
                    return Some(Err(ModelError::Reply(STOPPED.into())));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

impl Model for Replies<'_> {
    fn takes_pictures(&self) -> bool {
        true
    }

    fn stream(&self, messages: &[Message]) -> Pieces {
        self.job.show.think();
        let round = self.round.get() + 1;
        self.round.set(round);
        let mut system = String::new();
        let mut turns = Vec::new();
        for message in messages {
            match message.role {
                Role::System => system = message.content.clone(),
                Role::User => turns.push(Turn::User(message.content.clone())),
                Role::Assistant => turns.push(Turn::Assistant(message.content.clone())),
            }
        }
        let prompt = Prompt {
            system,
            turns,
            pictures: messages
                .last()
                .map(|last| last.pictures.clone())
                .unwrap_or_default(),
            round: NonZeroU32::new(round).expect("rounds count from one"),
            max_tokens: NonZeroU32::new(MAX_TOKENS).expect("a reply has room"),
        };
        let (sender, pieces) = mpsc::channel();
        let reply = Box::new(Reply {
            pieces,
            stopped: self.stopped.clone(),
        });
        if (self.stopped)() {
            let _ = sender.send(Some(Err(ModelError::Reply(STOPPED.into()))));
            return reply;
        }
        let text = {
            let sender = sender.clone();
            Arc::new(move |text: &str| {
                let _ = sender.send(Some(Ok(Piece {
                    text: text.to_owned(),
                    at: Instant::now(),
                })));
            })
        };
        // The request ends with the call, not with this reply: the script engine stops reading
        // at the answer or at a failed line, and the provider reports the usage only at the end.
        let cancel = self.job.cancel.clone();
        let model = self.job.model.clone();
        let with_pictures = !prompt.pictures.is_empty();
        self.job.replies.spawn_on(
            async move {
                let _ = sender.send(match model.complete(prompt, text, &cancel).await {
                    Ok(ModelFinishReason::Length) => Some(Err(ModelError::TooLong)),
                    Ok(_) => None,
                    Err(error) => Some(Err(match model_error(error.to_string()) {
                        // A model can be taken for one that takes pictures and refuse them: the
                        // script engine then asks again without.
                        ModelError::Reply(body) if with_pictures => {
                            ModelError::Status { code: 400, body }
                        }
                        error => error,
                    })),
                });
            },
            &self.job.runtime,
        );
        reply
    }
}

// `sample` crosses a service boundary that carries text only. These are the reasons of
// `ProviderFailure` as its `Display` writes them; under another text the goal fails at once
// instead of asking again.
fn model_error(text: String) -> ModelError {
    let code = [("(RateLimit)", 429), ("(ProviderUnavailable)", 503)]
        .into_iter()
        .find(|(reason, _)| text.contains(&format!("provider failed {reason}")));
    match code {
        Some((_, code)) => ModelError::Status { code, body: text },
        None => ModelError::Reply(text),
    }
}

const STOPPED: &str = "Maka stopped this call";
const REFUSED: &str = "Maka did not allow this action";
const WAIT_SLICE: Duration = Duration::from_millis(500);
/// How often a wait for the model or for the person looks for an emergency.
const POLL: Duration = Duration::from_millis(100);

/// The desktop of one goal. No line starts after the call is stopped, and a long wait ends early.
struct Halting<'a> {
    desktop: &'a mut dyn Desktop,
    show: &'a Show,
    halted: &'a dyn Fn() -> bool,
}

impl Halting<'_> {
    fn run_in_slices(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
        let stopped = || Outcome::Failed {
            reason: STOPPED.into(),
            nearby: String::new(),
        };
        if (self.halted)() {
            return stopped();
        }
        let Command::Wait {
            text,
            timeout_ms: Some(total),
        } = command
        else {
            return self.desktop.run(command, gate);
        };
        let end = Instant::now() + Duration::from_millis(*total);
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let outcome = self.desktop.run(
                &Command::Wait {
                    text: text.clone(),
                    timeout_ms: Some(left.min(WAIT_SLICE).as_millis() as u64),
                },
                gate,
            );
            match outcome {
                Outcome::Failed { .. } if (self.halted)() => return stopped(),
                Outcome::Failed { nearby, .. } if left <= WAIT_SLICE => {
                    return Outcome::Failed {
                        reason: format!("{text:?} did not appear in {total} ms"),
                        nearby,
                    };
                }
                Outcome::Failed { .. } => {}
                outcome => return outcome,
            }
        }
    }
}

impl Desktop for Halting<'_> {
    fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
        self.show.start(command);
        let outcome = self.run_in_slices(command, gate);
        self.show.settle(!matches!(
            outcome,
            Outcome::Failed { .. } | Outcome::Withheld { .. }
        ));
        if !command.is_read_only()
            && let Some((app, window)) = self.desktop.place()
        {
            self.show.focus(&app, window);
        }
        outcome
    }
    fn only_opens(&mut self, goal: &str) -> Option<String> {
        self.desktop.only_opens(goal)
    }
    fn place(&mut self) -> Option<(String, Option<u32>)> {
        self.desktop.place()
    }
    fn context(&mut self, goal: &str) -> String {
        self.desktop.context(goal)
    }
    fn prepare(&mut self, goal: &str, gate: &mut Gate) -> Option<String> {
        self.desktop.prepare(goal, gate)
    }
    fn obstacle(&mut self) -> Option<String> {
        self.desktop.obstacle()
    }
    fn open_dialog(&mut self) -> Option<String> {
        self.desktop.open_dialog()
    }
    fn unseen(&mut self) -> Option<String> {
        self.desktop.unseen()
    }
    fn untrue_path(&mut self, answer: &str) -> Option<String> {
        self.desktop.untrue_path(answer)
    }
    fn pictures(&mut self) -> (Vec<Vec<u8>>, bool) {
        if (self.halted)() {
            return Default::default();
        }
        self.desktop.pictures()
    }
    fn only_a_picture_shows(&mut self) -> bool {
        self.desktop.only_a_picture_shows()
    }
    fn settle(&mut self) {
        if !(self.halted)() {
            self.desktop.settle();
        }
    }
    fn cells_of_read(&mut self) -> Vec<String> {
        self.desktop.cells_of_read()
    }
    fn left_of_every(&mut self, goal: &str) -> Option<(String, Vec<String>)> {
        self.desktop.left_of_every(goal)
    }
    fn left_out(&mut self, goal: &str) -> Option<String> {
        self.desktop.left_out(goal)
    }
    fn kept(&mut self) -> Vec<String> {
        self.desktop.kept()
    }
    fn wall(&mut self) -> Option<Wall> {
        if (self.halted)() {
            return None;
        }
        let wall = self.desktop.wall()?;
        self.show.hand_over();
        Some(wall)
    }
    fn pause(&mut self, time: Duration) {
        let end = Instant::now() + time;
        while !(self.halted)() {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            self.desktop.pause(left.min(POLL));
        }
    }
    fn wait_for_model(&mut self, time: Duration) {
        self.show.model_busy();
        self.pause(time);
    }
    fn personal(&mut self) -> Vec<String> {
        self.desktop.personal()
    }
    fn checks_clicks(&self) -> bool {
        self.desktop.checks_clicks()
    }
    fn held(&mut self) -> Option<Duration> {
        self.desktop.held()
    }
    fn halted(&mut self) -> Option<String> {
        self.desktop.halted()
    }
    fn app(&mut self) -> Option<String> {
        self.desktop.app()
    }
    fn name_of(&mut self, text: &str, goal: &str) -> Result<Selector, String> {
        self.desktop.name_of(text, goal)
    }
    fn heed(&mut self, stopped: Stopped) {
        self.desktop.heed(stopped);
    }
    fn rest(&mut self) {
        self.desktop.rest();
    }
}

/// Why Maka itself ended a goal.
#[derive(Clone, Copy)]
enum End {
    Emergency,
    Cancelled,
    HandOver,
    Denied,
}

impl End {
    fn reason(self) -> &'static str {
        match self {
            Self::Emergency => "emergency",
            Self::Cancelled => "cancelled",
            Self::HandOver => "hand_over",
            Self::Denied => "denied",
        }
    }
}

fn evidence(reach: &Reach) -> Evidence {
    Evidence {
        action: match reach.act {
            Act::Open => "open",
            Act::Click => "click",
            Act::Type => "type",
            Act::Submit => "submit",
            Act::Key => "press",
            Act::Scroll => "scroll",
        },
        application: reach.app.clone(),
        role: reach.role.clone(),
        name: reach.name.clone(),
        keys: reach.keys.clone(),
        secure: reach.secure,
        anchor: reach.at.map(|(x, y)| [x, y]),
    }
}

/// Asks Safety, and the person where Safety says so. While the person decides, an emergency
/// cancels the call, which is what ends the confirmation.
fn authorize(job: &Job, evidence: &Evidence, stopped: &Stopped) -> Result<Option<End>, ToolError> {
    Ok(match job.runtime.block_on(job.safety.assess(evidence))? {
        Decision::Allow => None,
        Decision::HandOver => Some(End::HandOver),
        Decision::Deny => Some(End::Denied),
        Decision::Confirm => {
            let confirmed = job.runtime.block_on(async {
                let confirm = job.safety.confirm(evidence);
                tokio::pin!(confirm);
                loop {
                    tokio::select! {
                        confirmed = &mut confirm => break confirmed,
                        () = tokio::time::sleep(POLL) => {
                            if stopped() {
                                job.cancel.cancel();
                            }
                        }
                    }
                }
            })?;
            (!confirmed).then_some(End::Denied)
        }
    })
}

fn run(job: &Job, desktop: &mut dyn Desktop, emergency: Stopped) -> Result<Value, ToolError> {
    let end = Cell::new(None::<End>);
    let failure = RefCell::new(None::<ToolError>);
    let halted = || {
        if emergency() {
            end.set(Some(End::Emergency));
            job.cancel.cancel();
        } else if job.cancel.is_cancelled() && end.get().is_none() {
            end.set(Some(End::Cancelled));
        }
        job.cancel.is_cancelled()
    };
    let stopped: Stopped = {
        let (cancel, emergency) = (job.cancel.clone(), emergency.clone());
        Arc::new(move || cancel.is_cancelled() || emergency())
    };
    let mut gate = |reach: &Reach| {
        if halted() {
            return Some(STOPPED.to_owned());
        }
        let answer = authorize(job, &evidence(reach), &stopped);
        // The answer can take as long as the person does: what was true before it may not be now.
        if halted() {
            return Some(STOPPED.to_owned());
        }
        let refused = match answer {
            Ok(None) => {
                job.show.point(reach);
                return None;
            }
            Ok(Some(end)) => end,
            Err(error) => {
                failure.replace(Some(error));
                End::Denied
            }
        };
        end.set(Some(refused));
        Some(REFUSED.to_owned())
    };
    let mut watch = |_: &Line| {
        halted();
    };
    let model = Replies {
        job,
        stopped: &stopped,
        round: Cell::new(0),
    };
    desktop.heed(stopped.clone());
    let mut desktop = Halting {
        desktop,
        show: &job.show,
        halted: &halted,
    };
    let report = Driver::gated(&job.goal, &mut desktop, &model, &mut watch, &mut gate);
    if let Some(error) = failure.take() {
        return Err(error);
    }
    if report.outcome.is_err() {
        halted();
    }
    job.show
        .end(report.outcome.as_ref().ok(), end.get().is_some());
    let executed = report
        .lines
        .iter()
        .filter(|line| !matches!(line.step, Step::Failed { .. }))
        .count();
    let stopped = end.get().map(End::reason).or(match &report.outcome {
        Ok(_) => None,
        Err(GaveUp::Withheld { .. }) => Some("denied"),
        Err(GaveUp::Stopped { .. } | GaveUp::Verification { .. }) => Some("user_input"),
        Err(
            GaveUp::OutOfRounds | GaveUp::Model(_) | GaveUp::Busy { .. } | GaveUp::Declined { .. },
        ) => Some("step_failed"),
    });
    Ok(json!({
        "executed": executed,
        "stop": stopped.map(|reason| json!({"reason": reason, "nextStep": executed})),
        "results": [{
            "answer": report.outcome.as_ref().ok(),
            "lines": report.transcript().lines().collect::<Vec<_>>(),
        }],
        "elements": [],
        "error": report.outcome.as_ref().err().map(ToString::to_string),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cursor::activity::{Activity, Ending};
    use futures_util::future::BoxFuture;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// An app in memory. Every acting line reaches the control that `reaches` names, whatever
    /// the line calls it, as a real window does when a name matches loosely.
    #[derive(Default)]
    struct Scene {
        goal: Option<String>,
        reaches: Option<Reach>,
        ran: Vec<Command>,
        /// The command with this number finds the person in the app and gives up.
        busy_at: Option<usize>,
        halted: Option<String>,
        waits: Vec<u64>,
        during_wait: Option<CancellationToken>,
        during_act: Option<Arc<AtomicBool>>,
        heeds: Option<Stopped>,
        panics: bool,
        wall: Option<Wall>,
        pauses: usize,
        during_pause: Option<Arc<AtomicBool>>,
        only_opens: bool,
    }

    impl Desktop for Scene {
        fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
            assert!(!self.panics, "a fault in the desktop");
            if self.busy_at == Some(self.ran.len()) {
                let reason = "the person was using Notes for 10.0 seconds";
                self.halted = Some(reason.into());
                return Outcome::Failed {
                    reason: reason.into(),
                    nearby: String::new(),
                };
            }
            let act = match command {
                Command::Read { .. } => {
                    self.ran.push(command.clone());
                    return Outcome::Value("42".into());
                }
                Command::Wait { timeout_ms, .. } => {
                    self.waits.push(timeout_ms.unwrap_or(u64::MAX));
                    if let Some(cancel) = &self.during_wait {
                        cancel.cancel();
                    }
                    return Outcome::Failed {
                        reason: "not there yet".into(),
                        nearby: String::new(),
                    };
                }
                Command::Open { app } => {
                    if let Some(reason) = gate(&Reach::app(Act::Open, app)) {
                        return Outcome::Withheld { reason };
                    }
                    self.ran.push(command.clone());
                    return Outcome::Done;
                }
                Command::Type { .. } => Act::Type,
                Command::Key { .. } => Act::Key,
                _ => Act::Click,
            };
            let reach = Reach {
                act,
                ..self.reaches.clone().expect("a scene with a control")
            };
            if let Some(reason) = gate(&reach) {
                return Outcome::Withheld { reason };
            }
            self.ran.push(command.clone());
            if let Some(escape) = &self.during_act {
                escape.store(true, Ordering::SeqCst);
            }
            Outcome::Done
        }
        fn context(&mut self, _: &str) -> String {
            "app \"Notes\" window \"Notes\"\n button \"OK\"".into()
        }
        fn prepare(&mut self, goal: &str, _: &mut Gate) -> Option<String> {
            self.goal = Some(goal.into());
            None
        }
        fn only_opens(&mut self, _: &str) -> Option<String> {
            self.only_opens.then(|| "Notes".into())
        }
        fn place(&mut self) -> Option<(String, Option<u32>)> {
            Some(("Notes".into(), Some(7)))
        }
        fn heed(&mut self, stopped: Stopped) {
            self.heeds = Some(stopped);
        }
        fn halted(&mut self) -> Option<String> {
            self.halted.take()
        }
        fn wall(&mut self) -> Option<Wall> {
            self.wall.clone()
        }
        fn pause(&mut self, _: Duration) {
            self.pauses += 1;
            if let Some(escape) = &self.during_pause {
                escape.store(true, Ordering::SeqCst);
            }
        }
    }

    #[test]
    fn a_provider_without_room_is_told_from_one_that_failed() {
        use maka_agent_facts::model::error::{ProviderFailure, ProviderFailureReason as Reason};
        let error = |reason| {
            let failure = ProviderFailure::new(reason, "token rate limit", true, None);
            model_error(failed(failure).to_string())
        };
        assert!(error(Reason::RateLimit).is_busy());
        assert!(error(Reason::ProviderUnavailable).is_busy());
        assert!(!error(Reason::QuotaExhausted).is_busy());
    }

    #[derive(Default)]
    struct Replying {
        replies: Mutex<Vec<&'static str>>,
        rounds: Mutex<Vec<u32>>,
        /// The person presses Escape twice while this request, counted from zero, is out.
        escape_during: Option<(usize, Arc<AtomicBool>)>,
        /// How each request ended: `true` when it was cancelled before the provider was done.
        cut_short: Mutex<Vec<bool>>,
    }

    impl Completion for Replying {
        fn complete<'a>(
            &'a self,
            prompt: Prompt,
            text: Arc<dyn Fn(&str) + Send + Sync>,
            cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<ModelFinishReason, ToolError>> {
            Box::pin(async move {
                let request = {
                    let mut rounds = self.rounds.lock().unwrap();
                    rounds.push(prompt.round.get());
                    rounds.len() - 1
                };
                if let Some((_, escape)) =
                    self.escape_during.as_ref().filter(|(at, _)| *at == request)
                {
                    escape.store(true, Ordering::SeqCst);
                    tokio::select! {
                        () = cancel.cancelled() => {
                            self.cut_short.lock().unwrap().push(true);
                            return Err(failed("cancelled"));
                        }
                        () = tokio::time::sleep(Duration::from_secs(5)) => {}
                    }
                }
                let reply = {
                    let mut replies = self.replies.lock().unwrap();
                    if replies.is_empty() {
                        return Err(failed("no reply left"));
                    }
                    replies.remove(0)
                };
                for piece in reply.split_inclusive('\n') {
                    text(piece);
                }
                // The provider reports the usage some time after the last text.
                tokio::time::sleep(Duration::from_millis(40)).await;
                self.cut_short.lock().unwrap().push(cancel.is_cancelled());
                Ok(ModelFinishReason::Stop)
            })
        }
    }

    struct Policy {
        decision: Decision,
        confirms: bool,
        assessed: Mutex<Vec<Evidence>>,
        confirmed: Mutex<Vec<Evidence>>,
        /// The person presses Escape twice while Safety assesses.
        escape_during_assess: Option<Arc<AtomicBool>>,
        /// The person presses Escape twice instead of answering. The confirmation ends when the
        /// call is cancelled, as the real one does, and takes it for a yes after five seconds.
        escape_during_confirm: Option<(Arc<AtomicBool>, CancellationToken)>,
    }

    impl Safety for Policy {
        fn assess<'a>(
            &'a self,
            evidence: &'a Evidence,
        ) -> BoxFuture<'a, Result<Decision, ToolError>> {
            Box::pin(async move {
                self.assessed.lock().unwrap().push(evidence.clone());
                if let Some(escape) = &self.escape_during_assess {
                    escape.store(true, Ordering::SeqCst);
                }
                Ok(match evidence.action {
                    "open" => Decision::Allow,
                    _ => self.decision,
                })
            })
        }
        fn confirm<'a>(&'a self, evidence: &'a Evidence) -> BoxFuture<'a, Result<bool, ToolError>> {
            Box::pin(async move {
                self.confirmed.lock().unwrap().push(evidence.clone());
                if let Some((escape, cancel)) = &self.escape_during_confirm {
                    escape.store(true, Ordering::SeqCst);
                    tokio::select! {
                        () = cancel.cancelled() => return Ok(false),
                        () = tokio::time::sleep(Duration::from_secs(5)) => return Ok(true),
                    }
                }
                Ok(self.confirms)
            })
        }
    }

    struct Goal {
        scene: Scene,
        model: Arc<Replying>,
        policy: Arc<Policy>,
        cancel: CancellationToken,
        escape: Arc<AtomicBool>,
        shown: Vec<Activity>,
    }

    const SCRIPT: &str =
        "open \"Notes\"\nclick \"OK\"\nread \"Total\"\ntype \"hello\"\nsay \"It is {1}\"\n";

    impl Goal {
        fn new(decision: Decision, confirms: bool) -> Self {
            Self {
                scene: Scene {
                    reaches: Some(Reach {
                        role: "AXButton".into(),
                        name: "Delete All".into(),
                        at: Some((120.0, 48.0)),
                        ..Reach::app(Act::Click, "Notes")
                    }),
                    ..Scene::default()
                },
                model: Arc::new(Replying {
                    replies: Mutex::new(vec![SCRIPT, "say \"Done anyway\"\n"]),
                    ..Replying::default()
                }),
                policy: Arc::new(Policy {
                    decision,
                    confirms,
                    assessed: Mutex::default(),
                    confirmed: Mutex::default(),
                    escape_during_assess: None,
                    escape_during_confirm: None,
                }),
                cancel: CancellationToken::new(),
                escape: Arc::default(),
                shown: Vec::new(),
            }
        }

        fn model(&mut self) -> &mut Replying {
            Arc::get_mut(&mut self.model).expect("no run holds the model")
        }

        fn policy(&mut self) -> &mut Policy {
            Arc::get_mut(&mut self.policy).expect("no run holds the policy")
        }

        fn attempt(&mut self) -> Result<Value, ToolError> {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_time()
                .build()
                .unwrap();
            let (show, mut shown) = Show::recorded();
            let job = Job {
                goal: "Press OK in Notes and tell me the total".into(),
                model: self.model.clone(),
                safety: self.policy.clone(),
                cancel: self.cancel.clone(),
                runtime: runtime.handle().clone(),
                replies: TaskTracker::new(),
                show,
            };
            let escape = self.escape.clone();
            let emergency: Stopped = Arc::new(move || escape.load(Ordering::SeqCst));
            let result = guarded(&job, &mut self.scene, || Ok(emergency));
            // As `Session::work` does: the call returns when its requests have ended.
            runtime.block_on(async {
                job.replies.close();
                job.replies.wait().await;
            });
            drop(job);
            self.shown = std::iter::from_fn(|| shown.try_recv().ok()).collect();
            result
        }

        fn run(&mut self) -> Value {
            self.attempt().unwrap()
        }
    }

    #[test]
    fn each_line_runs_once_and_safety_sees_the_control_that_was_reached() {
        let mut goal = Goal::new(Decision::Allow, false);
        let result = goal.run();
        assert_eq!(result["results"][0]["answer"], "It is 42");
        assert_eq!(result["stop"], Value::Null);
        assert_eq!(result["executed"], 5);
        assert_eq!(goal.scene.ran.len(), 4);
        // The engine measures each typed or chosen value against the goal it was prepared with:
        // a desktop that is not given the goal withholds nothing.
        assert_eq!(
            goal.scene.goal.as_deref(),
            Some("Press OK in Notes and tell me the total")
        );
        assert_eq!(*goal.model.rounds.lock().unwrap(), [1]);
        // The script engine stops reading at the answer. The request still runs to its end, where
        // the provider reports the usage.
        assert_eq!(*goal.model.cut_short.lock().unwrap(), [false]);
        let assessed = goal.policy.assessed.lock().unwrap();
        let seen: Vec<_> = assessed
            .iter()
            .map(|e| {
                (
                    e.action,
                    e.application.as_str(),
                    e.role.as_str(),
                    e.name.as_str(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                ("open", "Notes", "", ""),
                ("click", "Notes", "AXButton", "Delete All"),
                ("type", "Notes", "AXButton", "Delete All"),
            ]
        );
        assert_eq!(assessed[1].anchor, Some([120.0, 48.0]));
    }

    #[test]
    fn a_goal_that_only_opens_an_app_needs_no_model() {
        let mut goal = Goal::new(Decision::Allow, false);
        goal.scene.only_opens = true;
        let result = goal.run();
        assert_eq!(result["error"], Value::Null);
        assert_eq!(goal.scene.ran.len(), 1);
        assert!(goal.model.rounds.lock().unwrap().is_empty());
    }

    #[test]
    fn the_person_sees_each_line_and_one_end() {
        let ends = |goal: &Goal| {
            let ends = goal.shown.iter().filter_map(|activity| match activity {
                Activity::End { ending, .. } => Some(*ending),
                _ => None,
            });
            ends.collect::<Vec<_>>()
        };
        let mut goal = Goal::new(Decision::Allow, false);
        goal.run();
        let count = |is: fn(&Activity) -> bool| goal.shown.iter().filter(|a| is(a)).count();
        assert_eq!(count(|a| matches!(a, Activity::Start { .. })), 4);
        assert_eq!(count(|a| matches!(a, Activity::Settle { done: true })), 4);
        assert_eq!(count(|a| matches!(a, Activity::Point { .. })), 2);
        assert_eq!(
            count(|a| matches!(
                a,
                Activity::Focus {
                    window: Some(7),
                    ..
                }
            )),
            1
        );
        assert_eq!(ends(&goal), [Ending::Done]);

        let mut goal = Goal::new(Decision::Allow, false);
        goal.scene.panics = true;
        assert!(goal.attempt().is_err());
        assert_eq!(ends(&goal), [Ending::Failed]);
    }

    #[test]
    fn a_line_that_safety_does_not_allow_stops_the_goal_before_it_acts() {
        for (decision, confirms, reason, asked) in [
            (Decision::Deny, true, "denied", 0),
            (Decision::HandOver, true, "hand_over", 0),
            (Decision::Confirm, false, "denied", 1),
        ] {
            let mut goal = Goal::new(decision, confirms);
            let result = goal.run();
            assert_eq!(result["stop"]["reason"], reason);
            assert_eq!(result["stop"]["nextStep"], 1);
            assert_eq!(result["results"][0]["answer"], Value::Null);
            assert_eq!(
                goal.scene.ran,
                [Command::Open {
                    app: "Notes".into()
                }]
            );
            assert_eq!(*goal.model.rounds.lock().unwrap(), [1]);
            let confirmed = goal.policy.confirmed.lock().unwrap();
            assert_eq!(confirmed.len(), asked);
            assert!(confirmed.iter().all(|e| e.name == "Delete All"));
        }
    }

    #[test]
    fn a_line_that_the_person_confirms_runs() {
        let mut goal = Goal::new(Decision::Confirm, true);
        let result = goal.run();
        assert_eq!(result["results"][0]["answer"], "It is 42");
        assert_eq!(goal.policy.confirmed.lock().unwrap().len(), 2);
        assert_eq!(goal.scene.ran.len(), 4);
    }

    #[test]
    fn a_cancelled_call_ends_a_long_wait_at_its_next_slice() {
        let mut goal = Goal::new(Decision::Allow, false);
        *goal.model.replies.lock().unwrap() =
            vec!["open \"Notes\"\nwait \"Saved\" 60000\nclick \"OK\"\n"];
        goal.scene.during_wait = Some(goal.cancel.clone());
        let result = goal.run();
        assert_eq!(result["stop"]["reason"], "cancelled");
        assert_eq!(goal.scene.waits, [WAIT_SLICE.as_millis() as u64]);
        assert_eq!(goal.scene.ran.len(), 1);
        assert_eq!(*goal.model.rounds.lock().unwrap(), [1]);
    }

    #[test]
    fn the_person_who_keeps_the_app_stops_the_goal_with_what_ran() {
        let mut goal = Goal::new(Decision::Allow, false);
        goal.scene.busy_at = Some(2);
        let result = goal.run();
        assert_eq!(result["stop"]["reason"], "user_input");
        assert_eq!(result["executed"], 2);
        let error = result["error"].as_str().unwrap();
        assert!(
            error.contains("the person was using Notes")
                && error.contains("2 lines ran before it (open \"Notes\"; click \"OK\")"),
            "{error}"
        );
        assert_eq!(goal.scene.ran.len(), 2);
        assert_eq!(*goal.model.rounds.lock().unwrap(), [1]);
    }

    #[test]
    fn a_double_escape_while_a_line_runs_lets_no_further_line_start() {
        let mut goal = Goal::new(Decision::Allow, false);
        goal.scene.during_act = Some(goal.escape.clone());
        let result = goal.run();
        assert_eq!(result["stop"]["reason"], "emergency");
        assert_eq!(goal.scene.ran.len(), 2);
        assert_eq!(*goal.model.rounds.lock().unwrap(), [1]);
        // The desktop was given the question that ends a text between two keys.
        assert!(goal.scene.heeds.as_ref().is_some_and(|stopped| stopped()));
        // An emergency ends the whole call: Safety and the model watch this token.
        assert!(goal.cancel.is_cancelled());
    }

    #[test]
    fn a_double_escape_while_the_goal_waits_at_a_check_ends_the_wait_and_the_goal() {
        let mut goal = Goal::new(Decision::Allow, false);
        goal.scene.wall = Some(Wall {
            what: "Verify you are human".into(),
            app: "Notes".into(),
            tab: String::new(),
        });
        goal.scene.during_pause = Some(goal.escape.clone());
        let result = goal.run();
        assert_eq!(result["stop"]["reason"], "emergency");
        assert_eq!(goal.scene.pauses, 1);
        assert!(goal.cancel.is_cancelled());
    }

    #[test]
    fn a_double_escape_during_a_model_request_ends_the_request_and_the_goal() {
        let mut goal = Goal::new(Decision::Allow, false);
        goal.model().escape_during = Some((0, goal.escape.clone()));
        let started = Instant::now();
        let result = goal.run();
        assert_eq!(result["stop"]["reason"], "emergency");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(*goal.model.cut_short.lock().unwrap(), [true]);
        assert!(goal.scene.ran.is_empty());
    }

    #[test]
    fn a_double_escape_while_the_person_is_asked_ends_the_question_and_the_goal() {
        let mut goal = Goal::new(Decision::Confirm, true);
        goal.policy().escape_during_confirm = Some((goal.escape.clone(), goal.cancel.clone()));
        let started = Instant::now();
        let result = goal.run();
        assert_eq!(result["stop"]["reason"], "emergency");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        // Only `open`, which this Safety allows without a question, ran.
        assert_eq!(goal.scene.ran.len(), 1);
    }

    #[test]
    fn a_double_escape_while_safety_assesses_stops_the_line_that_was_allowed() {
        let mut goal = Goal::new(Decision::Allow, false);
        goal.policy().escape_during_assess = Some(goal.escape.clone());
        let result = goal.run();
        assert_eq!(result["stop"]["reason"], "emergency");
        assert!(goal.scene.ran.is_empty());
    }

    #[test]
    fn a_panic_ends_its_goal_and_the_next_goal_runs() {
        let mut goal = Goal::new(Decision::Allow, false);
        goal.scene.panics = true;
        let error = goal.attempt().unwrap_err().to_string();
        assert!(error.contains("internal error"), "{error}");
        goal.scene.panics = false;
        *goal.model.replies.lock().unwrap() = vec![SCRIPT];
        assert_eq!(goal.run()["results"][0]["answer"], "It is 42");
    }

    #[test]
    fn a_goal_waits_for_the_input_device_and_a_cancelled_call_stops_waiting() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let cancel = CancellationToken::new();
            let steps_of_another_session = steps::DEVICE.lock().await;
            let waiting = Device::take(&cancel);
            tokio::pin!(waiting);
            let in_time = tokio::time::timeout(Duration::from_millis(50), &mut waiting).await;
            assert!(in_time.is_err(), "the goal took a device that steps hold");
            cancel.cancel();
            let stopped = tokio::time::timeout(Duration::from_secs(2), &mut waiting).await;
            assert!(stopped.expect("a cancelled call still waits").is_none());
            drop(steps_of_another_session);
            assert!(Device::take(&CancellationToken::new()).await.is_some());
            assert_eq!(cancelled()["stop"]["reason"], "cancelled");
        });
    }
}
