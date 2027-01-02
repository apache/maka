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

use super::*;
use maka_host_runtime::{
    application::Caller,
    shell::{ControlErrorKind, ControlInput, ShellHandle},
};
use maka_plugin_core::terminal::input::encoded_actions_byte_len;
use std::sync::Mutex;
use uuid::Uuid;

const MAX_RAW_INPUT_BYTES: usize = 32 * 1024;

enum Replay {
    Digest {
        sequence: u64,
        digest: [u8; 32],
        receipt: ControlReceipt,
    },
    Redacted {
        sequence: u64,
    },
}

impl Replay {
    fn sequence(&self) -> u64 {
        match self {
            Self::Digest { sequence, .. } | Self::Redacted { sequence } => *sequence,
        }
    }
}

fn new_replay_key() -> [u8; 32] {
    let mut key = [0u8; 32];
    key[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    key[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    key
}

fn control_digest(key: &[u8; 32], input: &Control) -> [u8; 32] {
    let mut hasher = maka_agent_authority::interaction_wait::KeyedHasher::new(key);
    hasher.update(&input.sequence.to_le_bytes());
    match input.size {
        Some(size) => {
            hasher.update(&[1]);
            hasher.update(&size.cols().to_le_bytes());
            hasher.update(&size.rows().to_le_bytes());
        }
        None => hasher.update(&[0]),
    }
    match &input.input {
        Some(raw) => {
            hasher.update(&[1]);
            hasher.update(raw.as_bytes());
        }
        None => hasher.update(&[0]),
    }
    hasher.update(&(input.actions.len() as u64).to_le_bytes());
    for action in &input.actions {
        use maka_plugin_core::terminal::input::InputAction;
        match action {
            InputAction::Text(text) => {
                hasher.update(&[1]);
                hasher.update(text.as_bytes());
            }
            InputAction::Paste(text) => {
                hasher.update(&[2]);
                hasher.update(text.as_bytes());
            }
            InputAction::Key { key, modifiers } => {
                hasher.update(&[3]);
                hasher.update(format!("{key:?}:{modifiers:?}").as_bytes());
            }
            InputAction::Mouse(mouse) => {
                hasher.update(&[4]);
                hasher.update(format!("{mouse:?}").as_bytes());
            }
        }
    }
    hasher.finalize()
}

fn zeroize_bytes(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        // SAFETY: each element reference is valid, aligned, and exclusively borrowed.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

fn zeroize_string(text: &mut String) {
    // SAFETY: overwriting with NUL bytes preserves valid UTF-8 before clearing.
    unsafe { zeroize_bytes(text.as_bytes_mut()) };
    text.clear();
}

fn zeroize_control(input: &mut Control) {
    if let Some(raw) = &mut input.input {
        zeroize_string(raw);
    }
    input.input = None;
    for action in &mut input.actions {
        match action {
            maka_plugin_core::terminal::input::InputAction::Text(text)
            | maka_plugin_core::terminal::input::InputAction::Paste(text) => zeroize_string(text),
            _ => {}
        }
    }
    input.actions.clear();
}

fn is_secret_observation(record: &ShellObservation) -> bool {
    record.secret_input || record.awaiting_input.is_some()
}

pub(in super::super) struct Lease {
    pub controller: Controller,
    pub cancellation: CancellationToken,
    caller: Caller,
    handle: ShellHandle,
    replay_key: [u8; 32],
    replay: Option<Replay>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.replay_key);
    }
}
struct Release {
    state: Arc<Mutex<Vec<Lease>>>,
    controller: Uuid,
    cancellation: CancellationToken,
    handle: ShellHandle,
}
impl Release {
    async fn finish(&self) {
        self.cancellation.cancel();
        let gate = self.handle.control_gate();
        let _joined = gate.lock().await;
        self.remove();
    }
    fn remove(&self) {
        self.state
            .lock()
            .unwrap()
            .retain(|lease| lease.controller.controller_id != self.controller);
    }
}
impl Drop for Release {
    fn drop(&mut self) {
        // Unexpected handler unwind also closes admission. Its resource Ticket
        // reports unconfirmed cleanup; the independent accepted control still joins.
        self.cancellation.cancel();
        self.remove();
    }
}
fn caller(context: &Context) -> Result<&Caller, ToolError> {
    context
        .caller()
        .ok_or_else(|| failed("Terminal control requires an authenticated caller"))
}
fn same_terminal_target(left: &Target, right: &Target) -> bool {
    left.session_id == right.session_id && left.reference == right.reference
}
fn matches(lease: &Lease, controller: &Controller, caller: &Caller) -> bool {
    same_terminal_target(&lease.controller.target, &controller.target)
        && lease.controller.controller_id == controller.controller_id
        && lease.caller == *caller
}
impl Processes {
    pub(in super::super) fn has_active_controller(
        &self,
        session_id: &str,
        reference: &str,
    ) -> bool {
        let state = self.controllers.lock().unwrap();
        state.iter().any(|lease| {
            lease.controller.target.session_id == session_id
                && lease.controller.target.reference == reference
                && !lease.cancellation.is_cancelled()
        })
    }

    async fn terminal_authorize(
        &self,
        target: &Target,
        handle: &ShellHandle,
        context: &Context,
    ) -> Result<Arc<ShellObservation>, ToolError> {
        let current = self
            .terminal_session(&target.session_id, true, context)
            .await?;
        let record = handle
            .latest()
            .ok_or_else(|| failed("Terminal is not ready"))?
            .map_err(worker_error)?;
        let is_agent = context.native_context::<NativeCallContext>().is_some();
        if is_agent && record.visibility != ShellVisibility::Model {
            return Err(failed("Active PTY is not available"));
        }
        if !matches_human_only(record.visibility, target.human_only) {
            return Err(failed("Active PTY is not available"));
        }
        if !record.state.active() || !record.output.is_pty() {
            return Err(failed("Only an active PTY can be controlled"));
        }
        if !context
            .scope()
            .sandbox_floor()
            .contains(&record.permissions.sandbox)
            .map_err(failed)?
        {
            return Err(failed(
                "PTY sandbox lacks the current private namespace restrictions; start a new terminal",
            ));
        }
        if current.configuration.permission_basis() != record.permissions.basis {
            return Err(failed(
                "PTY launch permissions no longer match this Session; start a new terminal",
            ));
        }
        Ok(record)
    }
    pub(super) async fn terminal_acquire(
        &self,
        target: Target,
        context: &Context,
    ) -> Result<Value, ToolError> {
        let caller = caller(context)?.clone();
        let id = self.terminal_id(&target)?;
        let mut handle = self
            .resources
            .get(&target.session_id, id)
            .ok_or_else(|| failed("Active PTY is not available"))?;
        let gate = handle.control_gate();
        let guard = tokio::select! { biased;
            _ = context.scope().cancellation.cancelled() => return Err(failed("Terminal acquire cancelled")),
            guard = gate.lock() => guard,
        };
        let record = self.terminal_authorize(&target, &handle, context).await?;
        cancelled(&context.scope().cancellation)?;
        if self.drain.is_cancelled() {
            return Err(failed("Process owner is draining"));
        }
        // The Host creates a fresh controller ID for each original subscription.
        // A reopened subscription cannot reuse an old generation's sequence.
        let controller = Controller {
            target,
            controller_id: Uuid::new_v4(),
        };
        let cancellation = context.scope().cancellation.child_token();
        {
            let mut state = self.controllers.lock().unwrap();
            state.retain(|lease| !lease.cancellation.is_cancelled());
            if state
                .iter()
                .any(|lease| same_terminal_target(&lease.controller.target, &controller.target))
            {
                return Err(failed("Terminal already has a connected controller"));
            }
            state.push(Lease {
                controller: controller.clone(),
                cancellation: cancellation.clone(),
                caller,
                handle: handle.clone(),
                replay_key: new_replay_key(),
                replay: None,
            });
        }
        let release = Release {
            state: self.controllers.clone(),
            controller: controller.controller_id,
            cancellation: cancellation.clone(),
            handle: handle.clone(),
        };
        drop(guard);
        let result = async {
            let value = completed(LeaseUpdate {
                controller_id: controller.controller_id,
                next_sequence: Some(1),
                held: true,
                resource: snapshot((*record).clone())?,
            })?;
            tokio::select! { biased;
                _ = cancellation.cancelled() => {},
                emitted = context.emit(value) => emitted.map_err(failed)?,
            }
            loop {
                if cancellation.is_cancelled() || self.drain.is_cancelled() {
                    break;
                }
                if let Some(record) = handle.latest()
                    && !record.map_err(worker_error)?.state.active()
                {
                    break;
                }
                tokio::select! { biased;
                    _ = cancellation.cancelled() => break,
                    _ = self.drain.cancelled() => break,
                    record = handle.changed() => { record.map_err(worker_error)?; },
                }
            }
            Ok::<_, ToolError>(())
        }
        .await;
        // This fence waits for any input admitted by this lease before returning
        // its final result. It releases only the lease, never the background task.
        release.finish().await;
        result?;
        let record = handle
            .latest()
            .ok_or_else(|| failed("Terminal snapshot unavailable"))?
            .map_err(worker_error)?;
        completed(LeaseUpdate {
            controller_id: controller.controller_id,
            next_sequence: None,
            held: false,
            resource: snapshot((*record).clone())?,
        })
    }
    pub(super) async fn terminal_control(
        &self,
        mut input: Control,
        context: &Context,
    ) -> Result<ControlReceipt, ToolError> {
        let caller = caller(context)?;
        self.terminal_id(&input.controller.target)?;
        if input.controller.controller_id.is_nil()
            || input.sequence == 0
            || input.sequence > MAX_SEQUENCE
            || (input.input.is_none() && input.actions.is_empty() && input.size.is_none())
        {
            return Err(failed("Invalid terminal control"));
        }
        if let Some(raw) = &input.input {
            if !input.actions.is_empty() {
                return Err(failed(
                    "Raw input and terminal actions are mutually exclusive",
                ));
            }
            if raw.is_empty() {
                return Err(failed("Raw input must be nonempty"));
            }
            if raw.len() > MAX_RAW_INPUT_BYTES {
                return Err(failed(format!(
                    "Raw input exceeds {MAX_RAW_INPUT_BYTES} bytes"
                )));
            }
        } else if !input.actions.is_empty() {
            encoded_actions_byte_len(&input.actions).map_err(failed)?;
        }
        let handle = {
            let state = self.controllers.lock().unwrap();
            state
                .iter()
                .find(|lease| {
                    matches(lease, &input.controller, caller) && !lease.cancellation.is_cancelled()
                })
                .map(|lease| lease.handle.clone())
                .ok_or_else(|| failed("Terminal controller is not held by this caller"))?
        };
        let gate = handle.control_gate();
        let _guard = tokio::select! { biased;
            _ = context.scope().cancellation.cancelled() => return Err(failed("Terminal input cancelled before admission")),
            guard = gate.lock() => guard,
        };
        let authorized = self
            .terminal_authorize(&input.controller.target, &handle, context)
            .await?;
        let pre_secret = is_secret_observation(&authorized);
        if context.scope().cancellation.is_cancelled() {
            zeroize_control(&mut input);
            return Err(failed("Operation cancelled"));
        }
        if self.drain.is_cancelled() {
            zeroize_control(&mut input);
            return Err(failed("Process owner is draining"));
        }
        let (pending, digest) = {
            let state = self.controllers.lock().unwrap();
            let Some(lease) = state.iter().find(|lease| {
                matches(lease, &input.controller, caller) && !lease.cancellation.is_cancelled()
            }) else {
                zeroize_control(&mut input);
                return Err(failed("Terminal controller subscription ended"));
            };
            let digest = control_digest(&lease.replay_key, &input);
            if let Some(previous) = &lease.replay
                && previous.sequence() == input.sequence
            {
                zeroize_control(&mut input);
                return match previous {
                    Replay::Digest {
                        digest: previous_digest,
                        receipt,
                        ..
                    } if *previous_digest == digest => Ok(receipt.clone()),
                    Replay::Digest { .. } => Err(failed(
                        "Controller sequence was retried with different input",
                    )),
                    Replay::Redacted { .. } => {
                        Err(failed("Secret terminal input cannot be retried"))
                    }
                };
            }
            let next_sequence = lease
                .replay
                .as_ref()
                .map_or(1, |previous| previous.sequence() + 1);
            if input.sequence != next_sequence {
                zeroize_control(&mut input);
                return Err(failed("Controller sequence is out of order"));
            }
            let data = if let Some(raw) = input.input.take() {
                ControlInput::Raw(raw)
            } else if input.actions.is_empty() {
                ControlInput::Raw(String::new())
            } else {
                ControlInput::Interactive(std::mem::take(&mut input.actions))
            };
            zeroize_control(&mut input);
            // Synchronous acceptance while the exact lease is still live. Its
            // later cancellation closes new admission, not this accepted effect.
            (
                handle.enqueue_control(data, input.size, CancellationToken::new()),
                digest,
            )
        };
        let result = match pending {
            Ok(receipt) => receipt.await,
            Err(error) => Err(error),
        };
        match result {
            Ok(result) => {
                let redact =
                    pre_secret || result.secret_input || is_secret_observation(&result.record);
                let receipt = ControlReceipt {
                    controller_id: input.controller.controller_id,
                    sequence: input.sequence,
                    accepted_bytes: result.accepted_bytes,
                    resized: result.resized,
                    resize_changed: result.resize_changed,
                };
                if let Some(lease) = self
                    .controllers
                    .lock()
                    .unwrap()
                    .iter_mut()
                    .find(|lease| matches(lease, &input.controller, caller))
                {
                    if input.sequence == MAX_SEQUENCE {
                        lease.cancellation.cancel();
                    }
                    lease.replay = Some(if redact {
                        Replay::Redacted {
                            sequence: input.sequence,
                        }
                    } else {
                        Replay::Digest {
                            sequence: input.sequence,
                            digest,
                            receipt: receipt.clone(),
                        }
                    });
                }
                Ok(receipt)
            }
            Err(error) => match error.kind {
                ControlErrorKind::Rejected => Err(failed(error)),
                ControlErrorKind::Unknown => Err(ToolError::CleanupUnconfirmed(error.to_string())),
                ControlErrorKind::Closed => {
                    if let Some(lease) = self
                        .controllers
                        .lock()
                        .unwrap()
                        .iter()
                        .find(|lease| matches(lease, &input.controller, caller))
                    {
                        lease.cancellation.cancel();
                    }
                    let mut handle = handle;
                    handle.stop();
                    handle.drained().await.map_err(worker_error)?;
                    Err(failed(error))
                }
            },
        }
    }
    pub(super) async fn terminal_release(
        &self,
        controller: Controller,
        context: &Context,
    ) -> Result<Released, ToolError> {
        let caller = caller(context)?;
        self.terminal_record(&controller.target, context).await?;
        if controller.controller_id.is_nil() {
            return Err(failed("Invalid terminal controller"));
        }
        let release = {
            let state = self.controllers.lock().unwrap();
            match state
                .iter()
                .find(|lease| same_terminal_target(&lease.controller.target, &controller.target))
            {
                Some(lease) if matches(lease, &controller, caller) => {
                    lease.cancellation.cancel();
                    Some(Release {
                        state: self.controllers.clone(),
                        controller: controller.controller_id,
                        cancellation: lease.cancellation.clone(),
                        handle: lease.handle.clone(),
                    })
                }
                Some(_) => {
                    return Err(failed(
                        "Terminal controller is held by another caller or subscription",
                    ));
                }
                None => None,
            }
        };
        if let Some(release) = &release {
            release.finish().await;
        }
        Ok(Released {
            controller_id: controller.controller_id,
            released: release.is_some(),
        })
    }
}
