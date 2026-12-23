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

use nsh_core::JsonValue;
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};

#[derive(Debug)]
pub enum Request {
    Pause(oneshot::Sender<Result<(), String>>),
    Resume,
    Reload,
}

/// One shell owns the requests; its admitted Host and journal survive reloads.
#[derive(Clone)]
pub struct UiReload(Arc<State>);

struct State {
    sender: mpsc::UnboundedSender<Request>,
    receiver: Mutex<Option<mpsc::UnboundedReceiver<Request>>>,
    restored: Mutex<JsonValue>,
    pause: Mutex<PauseAdmission>,
}

#[derive(Default)]
enum PauseAdmission {
    #[default]
    Available,
    Requested,
    Held,
    ReloadQueued,
}

struct PauseAttempt<'scope> {
    owner: Option<&'scope State>,
}

struct Reload {
    owner: UiReload,
    state: JsonValue,
}

#[must_use]
pub(crate) struct PendingReload(Option<Reload>);

impl State {
    fn resume(&self, admission: &mut PauseAdmission) -> Result<(), String> {
        let result = self
            .sender
            .send(Request::Resume)
            .map_err(|_| "the native UI is closed".into());
        // The ordered command owns resumption before a replacement Pause can enter.
        *admission = PauseAdmission::Available;
        result
    }

    fn cancel(&self) -> Result<(), String> {
        self.resume(&mut self.pause.lock().unwrap())
    }
}

impl PauseAttempt<'_> {
    fn hold(mut self) {
        let owner = self
            .owner
            .expect("the original pause attempt still owns cleanup");
        let mut admission = owner.pause.lock().unwrap();
        *admission = PauseAdmission::Held;
        self.owner = None;
    }

    fn cancel(mut self) -> Result<(), String> {
        self.owner
            .take()
            .expect("the original pause attempt still owns cleanup")
            .cancel()
    }
}

impl Drop for PauseAttempt<'_> {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.take()
            && let Err(error) = owner.cancel()
        {
            eprintln!("maka-workbench: could not resume cancelled UI pause: {error}");
        }
    }
}

impl PendingReload {
    pub(crate) fn enqueue(mut self) -> Result<(), String> {
        let Reload { owner, state } = self.0.take().expect("reload is queued once");
        let mut admission = owner.0.pause.lock().unwrap();
        let mut restored = owner.0.restored.lock().unwrap();
        let previous = std::mem::replace(&mut *restored, state);
        if owner.0.sender.send(Request::Reload).is_err() {
            *restored = previous;
            let error = "the native UI closed before reload was queued";
            return match owner.0.resume(&mut admission) {
                Ok(()) => Err(error.into()),
                Err(cleanup) => Err(format!("{error}; could not resume UI input: {cleanup}")),
            };
        }
        *admission = PauseAdmission::Available;
        Ok(())
    }
}

impl Drop for PendingReload {
    fn drop(&mut self) {
        if let Some(reload) = self.0.take()
            && let Err(error) = reload.owner.0.cancel()
        {
            eprintln!("maka-workbench: could not resume abandoned UI reload: {error}");
        }
    }
}

impl Default for UiReload {
    fn default() -> Self {
        let (sender, receiver) = mpsc::unbounded_channel();
        Self(Arc::new(State {
            sender,
            receiver: Mutex::new(Some(receiver)),
            restored: Mutex::new(JsonValue::Null),
            pause: Mutex::default(),
        }))
    }
}

impl UiReload {
    pub fn take_requests(&self) -> mpsc::UnboundedReceiver<Request> {
        self.0
            .receiver
            .lock()
            .unwrap()
            .take()
            .expect("one native shell owns its UI reload requests")
    }

    pub(crate) async fn pause(&self) -> Result<(), String> {
        let (ready, received) = oneshot::channel();
        let attempt = {
            let mut admission = self.0.pause.lock().unwrap();
            if !matches!(*admission, PauseAdmission::Available) {
                return Err("UI input pause is already owned".into());
            }
            self.0
                .sender
                .send(Request::Pause(ready))
                .map_err(|_| "the native UI is closed")?;
            *admission = PauseAdmission::Requested;
            PauseAttempt {
                owner: Some(&self.0),
            }
        };
        let result = match received.await {
            Ok(result) => result,
            Err(_) => Err("the native UI closed before input was paused".into()),
        };
        match result {
            Ok(()) => {
                attempt.hold();
                Ok(())
            }
            Err(error) => match attempt.cancel() {
                Ok(()) => Err(error),
                Err(cleanup) => Err(format!("{error}; could not resume UI input: {cleanup}")),
            },
        }
    }

    pub(crate) fn resume(&self) -> Result<(), String> {
        let mut admission = self.0.pause.lock().unwrap();
        match *admission {
            PauseAdmission::Available => Ok(()),
            PauseAdmission::Held => self.0.resume(&mut admission),
            PauseAdmission::Requested | PauseAdmission::ReloadQueued => {
                Err("the original UI pause is still in progress".into())
            }
        }
    }

    pub fn restored(&self) -> JsonValue {
        self.0.restored.lock().unwrap().clone()
    }

    /// Seeds restored UI state before loading a reconnected workbench so the
    /// active Root, session, and WSL selection survive a local Host restart.
    pub fn seed_restored(&self, state: JsonValue) {
        *self.0.restored.lock().unwrap() = state;
    }

    pub(crate) fn prepare(&self, state: JsonValue) -> Result<PendingReload, String> {
        let mut admission = self.0.pause.lock().unwrap();
        if !matches!(*admission, PauseAdmission::Held) {
            return Err("UI input must be paused before reload".into());
        }
        let pending = PendingReload(Some(Reload {
            owner: self.clone(),
            state,
        }));
        *admission = PauseAdmission::ReloadQueued;
        Ok(pending)
    }
}
