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

mod control;
use super::{
    Result, ShellError, Update,
    control::{Control, ControlError},
    handle::{HandoverState, StopState},
    output::Output,
    prompt,
    terminal::Terminal,
};
use futures_util::FutureExt;
use maka_event_log::root_store::SessionStore;
use maka_plugin_core::shell_run::ShellOutcome;
use maka_plugin_core::shell_run::ShellOutput;
use maka_plugin_core::shell_run::ShellPatch;
use maka_plugin_core::shell_run::ShellState;
use maka_plugin_core::shell_run::{AwaitingInput, ShellObservation, ShellRun};
use maka_plugin_core::terminal::TerminalSize;
use maka_process::pty::{self, PtyChild, PtyCommand, PtyIo};
use std::{
    num::NonZeroI64,
    process::ExitStatus,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PromptTiming {
    pub layer1_idle: Duration,
    pub layer1_idle_poll: Duration,
    pub layer2_idle: Duration,
}

impl Default for PromptTiming {
    fn default() -> Self {
        Self {
            layer1_idle: Duration::from_millis(200),
            layer1_idle_poll: Duration::from_secs(1),
            layer2_idle: Duration::from_millis(2500),
        }
    }
}

pub(super) struct Worker {
    pub log: SessionStore,
    pub record: Arc<ShellRun>,
    pub commands: mpsc::Receiver<Control>,
    pub updates: watch::Sender<Update>,
    pub handover: watch::Receiver<HandoverState>,
    pub cancellation: CancellationToken,
    pub stop: Arc<Mutex<StopState>>,
    pub cleanup_unconfirmed: Arc<AtomicBool>,
    pub persistence_failed: bool,
    pub output: Output,
    pub timing: PromptTiming,
    pub secret_input: bool,
    pub suspected_prompt: Option<String>,
}
impl Worker {
    pub async fn run(mut self, command: PtyCommand, size: TerminalSize) -> Result<()> {
        let mut terminal = Terminal::new(size, self.output.clone());
        let result = self.run_terminal(command, size, &mut terminal).await;
        terminal.close();
        result
    }

    async fn run_terminal(
        &mut self,
        command: PtyCommand,
        size: TerminalSize,
        terminal: &mut Terminal,
    ) -> Result<()> {
        let mut initial = (*self.record).clone();
        initial.output = ShellOutput::Pty {
            screen: terminal.display(),
        };
        if self.cancellation.is_cancelled() {
            return Err(ShellError::CancelledBeforeAdmission);
        }
        // T1: neither a native handle nor a process exists before this settles.
        self.record = match self.log.create_shell_run(initial).await {
            Ok(record) => Arc::new(record),
            Err(error) => {
                if matches!(
                    error,
                    maka_event_log::StoreError::CommitUnknown(_)
                        | maka_event_log::StoreError::OperationUnknown
                ) {
                    self.cleanup_unconfirmed.store(true, Ordering::Relaxed);
                }
                return Err(error.into());
            }
        };
        #[cfg(windows)]
        let command = command.with_startup_cancellation(self.cancellation.clone());
        let spawned = if self.cancellation.is_cancelled() {
            Err(maka_agent_facts::tools::ToolError::Failed(
                "PTY launch cancelled before spawn".into(),
            ))
        } else {
            pty::spawn(command, size).await
        };
        let (mut child, io) = match spawned {
            Ok(handles) => handles,
            Err(error @ maka_agent_facts::tools::ToolError::CleanupUnconfirmed(_)) => {
                return Err(error.into());
            }
            Err(error) => {
                return self
                    .persist(terminal, Some(finished(failed(&error))?))
                    .await;
            }
        };
        let result = match self.persist(terminal, Some(ShellState::Running)).await {
            Ok(()) => self.active(terminal, &mut child, &io).await,
            Err(error) => Err(error),
        };
        self.commands.close();
        terminal.fail_writes("PTY is closing");
        // Pending commands have performed no effect; acknowledge that explicitly.
        while let Ok(control) = self.commands.try_recv() {
            let _ = control
                .reply
                .send(Err(ControlError::new("PTY is closing", 0)));
        }
        let mut outcome = result.unwrap_or_else(|error| failed(&error));
        let mut cleanup_failure = None;
        if !matches!(
            outcome,
            ShellOutcome::Completed | ShellOutcome::Exited { .. }
        ) {
            match child.terminate() {
                Ok(applied) => {
                    self.stop.lock().unwrap().signal_applied =
                        Some(matches!(outcome, ShellOutcome::Cancelled { .. }) && applied);
                }
                Err(error) => {
                    self.stop.lock().unwrap().signal_applied = None;
                    outcome = failed(&error);
                    cleanup_failure = Some(error);
                }
            }
        }
        // Root exit, console close and final output are distinct fences. Never
        // await ClosePseudoConsole without a concurrent consumer of its output.
        let exited = CancellationToken::new();
        let closing = async {
            let result = child.wait().await;
            exited.cancel();
            result?;
            child.close().await
        };
        let draining = super::terminal::drain(terminal, &io, &exited);
        let (closed, drained) = tokio::join!(closing, draining);
        if let Err(error) = closed {
            cleanup_failure.get_or_insert(error);
        }
        if let Err(error) = drained {
            outcome = failed(&error);
        }
        drop(io);
        drop(child);
        terminal.fail_writes("PTY closed");
        self.settle(terminal, outcome, cleanup_failure).await
    }

    async fn settle(
        &mut self,
        terminal: &mut Terminal,
        outcome: ShellOutcome,
        cleanup_failure: Option<std::io::Error>,
    ) -> Result<()> {
        if let Some(error) = cleanup_failure {
            // Neither a terminal process state nor released Rust handles prove
            // native cleanup. Keep T1 recoverable and propagate the exact class
            // through the original worker update and request resource ticket.
            return Err(
                maka_agent_facts::tools::ToolError::CleanupUnconfirmed(error.to_string()).into(),
            );
        }
        if self.persistence_failed {
            // A commit-unknown is not repaired by writing a guessed next state.
            return Err(ShellError::Rejected(
                "PTY persistence failed; durable outcome requires recovery",
            ));
        }
        // T2 and final screen become visible together, after native cleanup.
        self.persist(terminal, Some(finished(outcome)?)).await
    }

    async fn active(
        &mut self,
        terminal: &mut Terminal,
        child: &mut PtyChild,
        io: &PtyIo,
    ) -> Result<ShellOutcome> {
        let timeout_ms = self.record.timeout_ms;
        let timeout = async move {
            match timeout_ms {
                Some(ms) => tokio::time::sleep(Duration::from_millis(ms)).await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(timeout);
        let mut buffer = [0; 16 * 1024];
        let mut eof = false;
        let mut last_activity = tokio::time::Instant::now();
        let mut layer1_checked = false;
        let mut layer2_checked = false;
        let mut prompt_output_gen: u64 = 0;
        let mut consumed_prompt_gen: Option<u64> = None;
        let mut next_l1_poll: Option<tokio::time::Instant> = None;
        let mut handover_closed = false;
        let mut probe_timer = Box::pin(tokio::time::sleep(Duration::ZERO));
        loop {
            let probe_deadline = if eof {
                None
            } else if self.secret_input {
                next_l1_poll.or(Some(last_activity + self.timing.layer1_idle))
            } else if !layer1_checked {
                Some(last_activity + self.timing.layer1_idle)
            } else {
                let l2 = (!layer2_checked && terminal.writes.is_empty())
                    .then_some(last_activity + self.timing.layer2_idle);
                match (next_l1_poll, l2) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                }
            };
            if let Some(deadline) = probe_deadline {
                probe_timer.as_mut().reset(deadline);
            }
            tokio::select! {
                _ = self.cancellation.cancelled() => return Ok(ShellOutcome::Cancelled { message: None }),
                _ = &mut timeout => return Ok(ShellOutcome::TimedOut { message: None }),
                status = child.wait() => return Ok(exit_outcome(status?)),
                read = io.read(&mut buffer), if !eof => {
                    let mut count = read?;
                    eof = count == 0;
                    // Coalesce only ready bytes, within the existing 16 KiB cut.
                    // Both native readers are cancellation-safe; never wait here
                    // for a fuller batch or delay a pending input/stop for one.
                    let mut failure = None;
                    while !eof && count < buffer.len() {
                        match io.read(&mut buffer[count..]).now_or_never() {
                            Some(Ok(0)) => eof = true,
                            Some(Ok(read)) => count += read,
                            Some(Err(error)) => { failure = Some(error); break; }
                            None => break,
                        }
                    }
                    // Complete the parser cut before persisting or handling controls.
                    terminal.output(&buffer[..count], eof)?;
                    self.suspected_prompt = None;
                    let pre_read_gen = prompt_output_gen;
                    if buffer[..count].iter().any(|b| !b.is_ascii_whitespace()) {
                        prompt_output_gen = prompt_output_gen.wrapping_add(1);
                    }
                    if eof {
                        self.secret_input = false;
                        next_l1_poll = None;
                    } else {
                        // Skip tcgetattr on high-throughput reads while not in secret_input;
                        // check immediately when secret_input is active for zero-latency recovery.
                        if self.secret_input {
                            self.refresh_layer1(terminal, child);
                            if !self.secret_input {
                                consumed_prompt_gen = Some(pre_read_gen);
                            }
                        }
                        last_activity = tokio::time::Instant::now();
                        layer1_checked = false;
                        layer2_checked = false;
                        next_l1_poll = self
                            .secret_input
                            .then_some(last_activity + self.timing.layer1_idle);
                    }
                    self.publish(terminal);
                    if let Some(error) = failure { return Err(error.into()); }
                }
                written = async { io.write(terminal.writes.front().unwrap().remaining()).await }, if !terminal.writes.is_empty() => {
                    let count = written?;
                    if count == 0 { return Err(std::io::Error::from(std::io::ErrorKind::WriteZero).into()); }
                    if terminal.writes.front_mut().unwrap().advance(count) {
                        self.suspected_prompt = None;
                        consumed_prompt_gen = Some(prompt_output_gen);
                        self.refresh_layer1(terminal, child);
                        last_activity = tokio::time::Instant::now();
                        layer1_checked = false;
                        layer2_checked = false;
                        next_l1_poll = self
                            .secret_input
                            .then_some(last_activity + self.timing.layer1_idle);
                        self.publish(terminal);
                        terminal.writes.pop_front().unwrap().finish(self.current_cut());
                    }
                }
                _ = &mut probe_timer, if probe_deadline.is_some() => {
                    let was_secret = self.secret_input;
                    self.refresh_layer1(terminal, child);
                    let now = tokio::time::Instant::now();
                    if self.secret_input {
                        self.suspected_prompt = None;
                        layer1_checked = true;
                        next_l1_poll = Some(now + self.timing.layer1_idle);
                        self.publish(terminal);
                    } else {
                        layer1_checked = true;
                        next_l1_poll = Some(now + self.timing.layer1_idle_poll);
                        if was_secret {
                            consumed_prompt_gen = Some(prompt_output_gen);
                            self.publish(terminal);
                        }
                        if !layer2_checked
                            && terminal.writes.is_empty()
                            && now.saturating_duration_since(last_activity) >= self.timing.layer2_idle
                        {
                            layer2_checked = true;
                            if consumed_prompt_gen != Some(prompt_output_gen) {
                                self.suspected_prompt =
                                    prompt::detect_suspected_prompt(&terminal.preview);
                                self.publish(terminal);
                            }
                        }
                    }
                }
                changed = self.handover.changed(), if !handover_closed => {
                    if changed.is_ok() {
                        self.publish(terminal);
                    } else {
                        handover_closed = true;
                    }
                }
                command = self.commands.recv(), if terminal.writes.is_empty() => {
                    match command {
                        Some(control) => self.control(terminal, child, control).await?,
                        None => return Ok(ShellOutcome::Cancelled { message: None }),
                    }
                }
            }
        }
    }

    pub(super) fn refresh_layer1(&mut self, terminal: &Terminal, child: &PtyChild) {
        self.secret_input = !terminal.preview.alternate_screen
            && child
                .input_mode()
                .is_some_and(|mode| !mode.echo && mode.canonical);
    }

    fn awaiting_input(&self) -> (Option<AwaitingInput>, u64) {
        let handover = self.handover.borrow();
        let generation = handover.generation;
        if !self.record.state.active() {
            return (None, generation);
        }
        if let Some((_, reason)) = handover.active.as_ref() {
            return (
                Some(AwaitingInput::ExplicitHandover {
                    reason: reason.clone(),
                }),
                generation,
            );
        }
        if self.secret_input {
            return (Some(AwaitingInput::SecretPrompt {}), generation);
        }
        (
            self.suspected_prompt
                .as_ref()
                .map(|prompt| AwaitingInput::SuspectedPrompt {
                    prompt: Some(prompt.clone()),
                }),
            generation,
        )
    }

    pub(super) fn publish(&mut self, terminal: &Terminal) {
        let active = self.record.state.active();
        let (awaiting_input, handover_generation) = self.awaiting_input();
        let observation = ShellObservation {
            record: self.record.clone(),
            preview: Some(terminal.preview.clone()),
            awaiting_input,
            secret_input: active && self.secret_input,
            handover_generation,
        };
        if self.updates.borrow().as_ref().is_some_and(|update| {
            update.as_ref().is_ok_and(|previous| {
                Arc::ptr_eq(&previous.record, &observation.record)
                    && previous.preview == observation.preview
                    && previous.awaiting_input == observation.awaiting_input
                    && previous.secret_input == observation.secret_input
                    && previous.handover_generation == observation.handover_generation
            })
        }) {
            return;
        }
        self.updates.send_replace(Some(Ok(Arc::new(observation))));
    }

    async fn persist(&mut self, terminal: &Terminal, state: Option<ShellState>) -> Result<()> {
        let output = ShellOutput::Pty {
            screen: terminal.display(),
        };
        let patch = ShellPatch {
            state,
            output: Some(output),
            updated_at: Some(now()?),
            ..Default::default()
        };
        match self
            .log
            .patch_shell_run(&self.record.session_id, &self.record.id, patch)
            .await
        {
            Ok(record) => {
                self.record = Arc::new(record);
                self.publish(terminal);
                Ok(())
            }
            Err(error) => {
                self.persistence_failed = true;
                self.cleanup_unconfirmed.store(true, Ordering::Relaxed);
                Err(error.into())
            }
        }
    }
}

pub(super) fn now() -> Result<u64> {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ShellError::Rejected("clock predates Unix epoch"))?
            .as_millis(),
    )
    .map_err(|_| ShellError::Rejected("clock exceeds shell timestamp range"))
}
pub(super) fn finished(outcome: ShellOutcome) -> Result<ShellState> {
    Ok(ShellState::Terminal {
        completed_at: now()?,
        outcome,
        observed_at: None,
    })
}
pub(super) fn failed(error: &impl std::fmt::Display) -> ShellOutcome {
    ShellOutcome::Failed {
        message: error.to_string().chars().take(512).collect(),
    }
}
pub(super) fn exit_outcome(status: ExitStatus) -> ShellOutcome {
    if status.success() {
        return ShellOutcome::Completed;
    }
    #[cfg(unix)]
    let code = {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .map(i64::from)
            .or_else(|| status.signal().map(|s| 128 + i64::from(s)))
    };
    #[cfg(windows)]
    let code = status.code().map(|code| i64::from(code as u32));
    match code.and_then(NonZeroI64::new) {
        Some(code) => ShellOutcome::Exited {
            code,
            message: None,
        },
        None => failed(&"PTY exited without an exit code"),
    }
}
