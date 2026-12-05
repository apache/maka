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

pub(crate) mod native_computer;

use crate::desktop::{NativeCleanup, NativeEpochId, observe_retirement};

#[cfg(not(target_os = "windows"))]
use cua_driver_sdk::HostSessionOptions;
use cua_driver_sdk::{
    ConfiguredDriverOptions, CuaDriver, CuaDriverSession, DriverError, RuntimeAuthorizationOptions,
    SessionPermissionMode, worker::ActionCompletion,
};
use futures_util::future::BoxFuture;
use maka_agent_facts::capability::CallResult;
use maka_agent_facts::{language::Language, tools::ToolError};
use serde_json::Value;
use std::sync::Arc;
#[cfg(not(target_os = "windows"))]
use tokio::sync::OnceCell;
use tokio::sync::{Mutex, watch};
use tokio_util::sync::CancellationToken;

pub(crate) fn native_configuration(audio_enabled: bool) -> ConfiguredDriverOptions {
    ConfiguredDriverOptions {
        claude_code_compatibility: false,
        audio_enabled,
        authorization: RuntimeAuthorizationOptions {
            allowed_modes: vec![SessionPermissionMode::Standard],
            compatibility_mode: SessionPermissionMode::Standard,
            compatibility_capability_manifest_path: None,
            compatibility_bounded_manifest_path: None,
            unrestricted_acknowledged: false,
            max_session_ttl_seconds: 86400,
            max_idle_ttl_seconds: 86400,
        },
    }
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    #[cfg(not(target_os = "windows"))]
    Active(Arc<CuaDriver>),
    Closing(Option<Arc<CuaDriver>>),
    Closed,
}

/// One native runtime per Host process, created only after authorization/T1.
#[derive(Default)]
pub struct Driver {
    state: State,
    pub(crate) audio_enabled: bool,
    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    native_input: Arc<Mutex<Option<native_computer::ActiveInput>>>,
    sessions: std::collections::HashMap<NativeEpochId, Arc<BoundSession>>,
    #[cfg(target_os = "windows")]
    native_owner: crate::desktop::worker::native_owner::NativeOwner,
    retiring_epochs: std::collections::HashMap<NativeEpochId, RetiringEpoch>,
    pub(crate) cursors: crate::cursor::Host,
    pub(crate) windows: crate::desktop::worker::Worker,
    pub(crate) browsers: Arc<tokio::sync::Mutex<crate::browser::Host>>,
    pub(crate) extension_browsers: crate::browser::provider::ExtensionCache,
    #[cfg(target_os = "macos")]
    mac_controllers: std::collections::HashMap<i32, MacController>,
}

#[cfg(target_os = "macos")]
struct MacController {
    generation: String,
    controller: crate::macos::controller::Controller,
}

struct BoundSession {
    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    native_turns: Mutex<native_computer::NativeTurns>,
    session: Arc<CuaDriverSession>,
    #[cfg(not(target_os = "windows"))]
    started: OnceCell<Result<(), DriverError>>,
}

struct RetiringEpoch {
    pending: NativeCleanup,
    _session: Option<Arc<CuaDriverSession>>,
    // Retain actual held-input owners even after an unconfirmed cleanup.
    _bound: Option<Arc<BoundSession>>,
    #[cfg(target_os = "macos")]
    _controllers: Vec<crate::macos::controller::Controller>,
}

enum NativeCoordinates {
    Captured,
    WindowPixels,
    #[cfg(target_os = "windows")]
    CapturedInGeneration(crate::desktop::worker::native_owner::NativeGeneration),
    #[cfg(target_os = "windows")]
    WindowFrame(
        crate::desktop::worker::native_owner::NativeGeneration,
        cua_driver_sdk::NativeWindowFrame,
    ),
    #[cfg(target_os = "windows")]
    RawWindowObservation(crate::desktop::worker::native_owner::NativeGeneration),
}

#[derive(Clone)]
pub(crate) enum AudioCompletion {
    #[cfg(not(target_os = "windows"))]
    Embedded(cua_driver_sdk::AudioCompletion),
    #[cfg(target_os = "windows")]
    Worker(crate::desktop::worker::native_owner::NativeAudioCompletion),
}
impl AudioCompletion {
    pub(crate) async fn wait(&self) -> Result<(), ToolError> {
        match self {
            #[cfg(not(target_os = "windows"))]
            Self::Embedded(completion) => completion
                .wait()
                .await
                .map_err(|error| ToolError::CleanupUnconfirmed(error.to_string())),
            #[cfg(target_os = "windows")]
            Self::Worker(completion) => completion.wait().await,
        }
    }
}

#[cfg(not(target_os = "windows"))]
impl BoundSession {
    async fn ready(&self, language: Language) -> Result<Arc<CuaDriverSession>, ToolError> {
        self.started
            .get_or_init(|| async {
                self.session
                    .start_session(cua_driver_contract::StartSessionInput {
                        session: None,
                        capture_scope: None,
                        cursor_theme: None,
                        cursor_motion: None,
                    })
                    .await
                    .map(|_| ())
            })
            .await
            .as_ref()
            .map_err(|error| native_error(error, language))?;
        Ok(self.session.clone())
    }
}

#[cfg(target_os = "windows")]
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WindowsObservationCommit {
    pub frame: cua_driver_sdk::NativeWindowFrame,
    pub logical_size: Option<[u32; 2]>,
    pub captures: WindowsCaptureCommit,
    pub image_bounds: Option<[i32; 4]>,
    pub target_committed: bool,
}
#[cfg(target_os = "windows")]
#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum WindowsCaptureCommit {
    Unchanged,
    Cleared,
    Replaced { id: String },
}
#[cfg(target_os = "windows")]
pub(crate) struct NativeWindowsCall<T> {
    pub value: T,
    pub source: Option<crate::desktop::worker::native_owner::NativePresentationSource>,
}
#[cfg(target_os = "windows")]
impl<T> NativeWindowsCall<T> {
    pub(crate) fn metadata(value: T) -> Self {
        Self {
            value,
            source: None,
        }
    }
    pub(crate) fn map<U>(self, f: impl FnOnce(T) -> U) -> NativeWindowsCall<U> {
        NativeWindowsCall {
            value: f(self.value),
            source: self.source,
        }
    }
}
#[cfg(target_os = "windows")]
type CoordinateCall = NativeWindowsCall<CallResult>;
#[cfg(not(target_os = "windows"))]
type CoordinateCall = CallResult;

#[cfg(target_os = "windows")]
pub(crate) struct WindowsObservationResult {
    pub source: Option<crate::desktop::worker::native_owner::NativePresentationSource>,
    pub commit: Option<WindowsObservationCommit>,
    pub result: Result<CallResult, ToolError>,
}

impl Driver {
    #[cfg(target_os = "windows")]
    pub(crate) async fn windows_native_generation(
        driver: &Arc<Mutex<Self>>,
        epoch: NativeEpochId,
    ) -> Result<crate::desktop::worker::native_owner::NativeGeneration, ToolError> {
        let owner = driver.lock().await.native_owner.clone();
        owner.generation(epoch).await
    }

    #[cfg(target_os = "windows")]
    pub(crate) async fn invoke_in_generation(
        driver: &Arc<Mutex<Self>>,
        tool: (&str, Value),
        epoch: NativeEpochId,
        expected: crate::desktop::worker::native_owner::NativeGeneration,
        cancellation: &CancellationToken,
        language: Language,
        invocation: &crate::InvocationContext<'_>,
    ) -> Result<NativeWindowsCall<CallResult>, ToolError> {
        Self::invoke_with_coordinates(
            driver,
            tool,
            epoch,
            cancellation,
            language,
            NativeCoordinates::CapturedInGeneration(expected),
            invocation,
        )
        .await
    }

    #[cfg(target_os = "windows")]
    pub(crate) async fn invoke_native_window_frame_in_generation(
        driver: &Arc<Mutex<Self>>,
        tool: (&str, Value),
        epoch: NativeEpochId,
        expected: (
            crate::desktop::worker::native_owner::NativeGeneration,
            cua_driver_sdk::NativeWindowFrame,
        ),
        cancellation: &CancellationToken,
        language: Language,
        invocation: &crate::InvocationContext<'_>,
    ) -> Result<NativeWindowsCall<CallResult>, ToolError> {
        Self::invoke_with_coordinates(
            driver,
            tool,
            epoch,
            cancellation,
            language,
            NativeCoordinates::WindowFrame(expected.0, expected.1),
            invocation,
        )
        .await
    }

    #[cfg(target_os = "windows")]
    pub(crate) async fn observe_raw_windows_in_generation(
        driver: &Arc<Mutex<Self>>,
        input: Value,
        epoch: NativeEpochId,
        expected: crate::desktop::worker::native_owner::NativeGeneration,
        cancellation: &CancellationToken,
        language: Language,
        invocation: &crate::InvocationContext<'_>,
    ) -> Result<WindowsObservationResult, ToolError> {
        let result = Self::invoke_windows(
            driver,
            ("get_window_state", input),
            epoch,
            cancellation,
            language,
            NativeCoordinates::RawWindowObservation(expected),
            invocation,
        )
        .await?;
        // Read the producer's commit before the ordinary error mapper discards
        // the failed response. A failed observation is never a rollback ACK.
        let call: CallResult = serde_json::from_str(&result.value.raw_json).map_err(|error| {
            ToolError::OutcomeUnknown(format!("invalid native observation result: {error}"))
        })?;
        let commit = call
            .structured_content
            .as_ref()
            .and_then(|value| value.get("_native_window_observation"))
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(|error| {
                ToolError::OutcomeUnknown(format!("invalid native observation commit: {error}"))
            })?;
        let mapped = if result.value.is_error {
            windows_native_result(result.value, language)
        } else {
            Ok(call)
        };
        Ok(WindowsObservationResult {
            source: result.source,
            commit,
            result: mapped,
        })
    }

    #[cfg(target_os = "windows")]
    pub(crate) async fn start_windows_audio(
        driver: &Arc<Mutex<Self>>,
        input: Value,
        epoch: NativeEpochId,
        cancellation: &CancellationToken,
        language: Language,
        invocation: &crate::InvocationContext<'_>,
    ) -> Result<(CallResult, AudioCompletion), ToolError> {
        let (owner, audio) = {
            let driver = driver.lock().await;
            if matches!(driver.state, State::Closing(_) | State::Closed) {
                return Err(ToolError::Failed("Computer Use Host is closing".into()));
            }
            (driver.native_owner.clone(), driver.audio_enabled)
        };
        let reply = owner
            .invoke(
                ("start_audio_recording", input),
                crate::desktop::worker::native_owner::NativeInvocationTarget {
                    epoch,
                    expected: None,
                    coordinate_frame:
                        crate::desktop::worker::native_owner::NativeCoordinateFrame::Screenshot,
                },
                audio,
                cancellation,
                language,
                invocation,
            )
            .await?;
        let result = windows_native_result(reply.result, language)?;
        let completion = reply.audio.ok_or_else(|| {
            ToolError::CleanupUnconfirmed(
                "native audio started without its original capture observation".into(),
            )
        })?;
        Ok((result, AudioCompletion::Worker(completion)))
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn finish_windows_turn(
        &self,
        epoch: NativeEpochId,
        session: &str,
        turn: &str,
        execution: &crate::ExecutionCorrelation,
    ) -> BoxFuture<'static, Result<(), ToolError>> {
        let owner = self.native_owner.clone();
        let session = session.to_owned();
        let turn = turn.to_owned();
        let execution = execution.clone();
        // Same explicit cleanup custody: losing an observer does not cancel a
        // native monitor/process retirement already accepted by the Host.
        let task =
            tokio::spawn(
                async move { owner.finish_turn(epoch, &session, &turn, &execution).await },
            );
        Box::pin(async move {
            task.await.map_err(|error| {
                ToolError::CleanupUnconfirmed(format!(
                    "native turn close custodian failed: {error}"
                ))
            })?
        })
    }
    #[cfg(target_os = "macos")]
    pub(crate) async fn mac_keyboard_layout(
        driver: &Arc<Mutex<Self>>,
    ) -> Result<Option<platform_macos::input::native_keyboard::NativeKeyboardLayout>, ToolError>
    {
        use crate::macos::page_scroll::metadata::{Observation, Query};
        let pending = {
            let mut driver = driver.lock().await;
            driver.mac_admission()?;
            driver.cursors.mac_metadata(Query::KeyboardLayout)
        };
        let Observation::KeyboardLayout { layout } = pending.await? else {
            return Err(ToolError::Failed(
                "unexpected native keyboard layout observation".into(),
            ));
        };
        Ok(layout)
    }

    #[cfg(target_os = "macos")]
    pub(crate) async fn mac_controller(
        driver: &Arc<Mutex<Self>>,
        pid: i32,
        generation: &str,
    ) -> Result<crate::macos::controller::Controller, ToolError> {
        use crate::macos::page_scroll::metadata::{Observation, Query};
        Self::verify_mac_generation(driver, pid, generation).await?;
        let pending = {
            let mut driver = driver.lock().await;
            driver.mac_admission()?;
            driver.cursors.mac_metadata(Query::Process { pid })
        };
        let Observation::Process { application } = pending.await? else {
            return Err(ToolError::Failed(
                "unexpected native process observation".into(),
            ));
        };
        let Some(application) = application.filter(|app| !app.terminated) else {
            Self::retire_mac_generation(driver, pid, generation).await?;
            return Err(ToolError::Failed(
                "stale_target: native application terminated".into(),
            ));
        };
        Self::verify_mac_generation(driver, pid, generation).await?;
        loop {
            Self::verify_mac_generation(driver, pid, generation).await?;
            let controller = {
                let mut driver = driver.lock().await;
                driver.mac_admission()?;
                driver.select_mac_controller(pid, generation, application.bundle_identifier.clone())
            };
            match controller {
                Ok(controller) => {
                    // Start at authorized getApp, so notifications are retained
                    // even before the first indexed or pointer action.
                    controller.ensure_started().await?;
                    return Ok(controller);
                }
                Err(controller) => {
                    // A recycled PID or closed owner must settle before a new
                    // getApp can replace it; never reopen its issued handles.
                    Self::retire_mac_controller_owner(driver, pid, controller).await?;
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    fn select_mac_controller(
        &mut self,
        pid: i32,
        generation: &str,
        bundle: Option<String>,
    ) -> Result<crate::macos::controller::Controller, crate::macos::controller::Controller> {
        match self.mac_controllers.entry(pid) {
            std::collections::hash_map::Entry::Occupied(entry)
                if entry.get().generation == generation
                    && entry.get().controller.accepts_bindings() =>
            {
                Ok(entry.get().controller.clone())
            }
            std::collections::hash_map::Entry::Occupied(entry) => {
                Err(entry.get().controller.clone())
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                let controller =
                    crate::macos::controller::Controller::new(pid, generation.to_owned(), bundle);
                entry.insert(MacController {
                    generation: generation.to_owned(),
                    controller: controller.clone(),
                });
                Ok(controller)
            }
        }
    }

    #[cfg(target_os = "macos")]
    fn mac_admission(&self) -> Result<(), ToolError> {
        if matches!(self.state, State::Closing(_) | State::Closed) {
            return Err(ToolError::Failed("Computer Use Host is closing".into()));
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    async fn verify_mac_generation(
        driver: &Arc<Mutex<Self>>,
        pid: i32,
        generation: &str,
    ) -> Result<(), ToolError> {
        let process_id = u32::try_from(pid).map_err(native_identity_error)?;
        let error = match crate::identity::process(process_id) {
            Ok(current) if current == generation => return Ok(()),
            Ok(_) => ToolError::Failed("stale_target: native application process changed".into()),
            Err(error) => ToolError::Failed(format!(
                "stale_target: native application process unavailable: {error}"
            )),
        };
        Self::retire_mac_generation(driver, pid, generation)
            .await
            .map_err(|cleanup| ToolError::CleanupUnconfirmed(format!("{error}; {cleanup}")))?;
        Err(error)
    }

    #[cfg(target_os = "macos")]
    pub(crate) async fn retire_mac_generation(
        driver: &Arc<Mutex<Self>>,
        pid: i32,
        generation: &str,
    ) -> Result<(), ToolError> {
        let controller = driver
            .lock()
            .await
            .mac_controllers
            .get(&pid)
            .filter(|record| record.generation == generation)
            .map(|record| record.controller.clone());
        if let Some(controller) = controller {
            Self::retire_mac_controller_owner(driver, pid, controller).await?;
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    async fn retire_mac_controller_owner(
        driver: &Arc<Mutex<Self>>,
        pid: i32,
        controller: crate::macos::controller::Controller,
    ) -> Result<(), ToolError> {
        controller.close().await?;
        let mut driver = driver.lock().await;
        if driver
            .mac_controllers
            .get(&pid)
            .is_some_and(|record| record.controller.same_owner(&controller))
        {
            driver.mac_controllers.remove(&pid);
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(crate) async fn native_page_scroll(
        driver: &Arc<Mutex<Self>>,
        request: platform_macos::input::page_scroll::NativePageScrollRequest,
        epoch: NativeEpochId,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<CallResult, ToolError> {
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed(
                "Computer Use cancelled before page dispatch".into(),
            ));
        }
        let bound = Self::bind_epoch(driver, epoch, language).await?;
        let session = bound.ready(language).await?;
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed(
                "Computer Use cancelled before page dispatch".into(),
            ));
        }
        let result = session
            .scroll_native_pages(request)
            .await
            .map_err(|error| native_error(&error, language))?;
        native_input_result(result, language)
    }

    #[cfg(target_os = "macos")]
    pub(crate) async fn native_pointer_move(
        driver: &Arc<Mutex<Self>>,
        request: platform_macos::input::native_move::NativeMoveRequest,
        epoch: NativeEpochId,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<CallResult, ToolError> {
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed(
                "Computer Use cancelled before native move dispatch".into(),
            ));
        }
        let bound = Self::bind_epoch(driver, epoch, language).await?;
        let session = bound.ready(language).await?;
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed(
                "Computer Use cancelled before native move dispatch".into(),
            ));
        }
        let result = session
            .move_native_pointer(request)
            .await
            .map_err(|error| native_error(&error, language))?;
        native_input_result(result, language)
    }
    pub fn with_audio(audio_enabled: bool) -> Self {
        Self {
            audio_enabled,
            windows: crate::desktop::worker::Worker::with_audio(audio_enabled),
            ..Default::default()
        }
    }
    /// Embedding hosts may provide their trusted cursor-capable executable.
    pub fn with_cursor_executable(path: std::path::PathBuf) -> Self {
        Self {
            cursors: crate::cursor::Host::with_executable(path),
            ..Default::default()
        }
    }
    pub fn release_epoch(
        &mut self,
        epoch: NativeEpochId,
    ) -> BoxFuture<'static, Result<(), ToolError>> {
        self.reap_retired_epochs();
        if let Some(retirement) = self.retiring_epochs.get(&epoch) {
            let pending = retirement.pending.clone();
            #[cfg(all(target_os = "linux", not(target_env = "musl")))]
            let failed = matches!(*pending.borrow(), Some(Err(_)));
            #[cfg(all(target_os = "linux", not(target_env = "musl")))]
            let pending = if failed {
                self.retry_failed_raw_retirement(epoch)
            } else {
                pending
            };
            return Box::pin(observe_retirement(pending));
        }
        let bound = self.sessions.remove(&epoch);
        let session = bound.as_ref().map(|bound| bound.session.clone());
        #[cfg(target_os = "macos")]
        let controllers: Vec<_> = self
            .mac_controllers
            .values()
            .map(|record| record.controller.clone())
            .collect();
        #[cfg(target_os = "windows")]
        let native_owner = self.native_owner.clone();
        #[cfg(not(target_os = "windows"))]
        let has_resources = session.is_some();
        #[cfg(target_os = "windows")]
        let has_resources = true;
        #[cfg(target_os = "macos")]
        let has_resources = has_resources || !controllers.is_empty();
        if !has_resources {
            return Box::pin(async { Ok(()) });
        }
        let (reply, pending) = watch::channel(None);
        self.retiring_epochs.insert(
            epoch,
            RetiringEpoch {
                pending: pending.clone(),
                _session: session.clone(),
                _bound: bound.clone(),
                #[cfg(target_os = "macos")]
                _controllers: controllers.clone(),
            },
        );
        // One custodian owns the complete epoch cleanup. Observers cannot
        // delay AX retirement past a replacement or cancel native teardown.
        tokio::spawn(async move {
            let mut failures = Vec::new();
            #[cfg(target_os = "windows")]
            if let Err(error) = native_owner.close_epoch(epoch).await {
                failures.push(error.to_string());
            }
            #[cfg(all(target_os = "linux", not(target_env = "musl")))]
            if let Some(bound) = bound
                && let Err(error) = bound.close_raw_native().await
            {
                // Actual input/clipboard resources remain on this same
                // retired binding. Do not drain or close its SDK session.
                let _ = reply.send(Some(Err(error)));
                return;
            }
            #[cfg(target_os = "macos")]
            for controller in controllers {
                if let Err(error) = controller.release_epoch(epoch).await {
                    failures.push(error.to_string());
                }
            }
            if let Some(session) = session
                && let Err(error) = close_retired_sdk_session(session).await
            {
                failures.push(error.to_string());
            }
            let result = if failures.is_empty() {
                Ok(())
            } else {
                Err(ToolError::CleanupUnconfirmed(failures.join("; ")))
            };
            let _ = reply.send(Some(result));
        });
        Box::pin(observe_retirement(pending))
    }

    // Retry only the original resources after a terminal cleanup failure.
    // The old user action and its receipt are never replayed.
    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    fn retry_failed_raw_retirement(&mut self, epoch: NativeEpochId) -> NativeCleanup {
        let retirement = self
            .retiring_epochs
            .get_mut(&epoch)
            .expect("terminal cleanup retries an existing retired epoch");
        let failed = retirement
            .pending
            .borrow()
            .as_ref()
            .is_some_and(Result::is_err);
        if !failed {
            return retirement.pending.clone();
        }
        let bound = retirement._bound.clone();
        let session = retirement._session.clone();
        let (reply, pending) = watch::channel(None);
        // The old watch stays terminal Err for all existing observers. Only
        // this existing record tracks the genuinely new fixed-cleanup attempt.
        retirement.pending = pending.clone();
        tokio::spawn(async move {
            if let Some(bound) = bound
                && let Err(error) = bound.close_raw_native().await
            {
                let _ = reply.send(Some(Err(error)));
                return;
            }
            let result = if let Some(session) = session {
                close_retired_sdk_session(session)
                    .await
                    .map_err(|error| ToolError::CleanupUnconfirmed(error.to_string()))
            } else {
                Ok(())
            };
            let _ = reply.send(Some(result));
        });
        pending
    }

    fn reap_retired_epochs(&mut self) {
        self.retiring_epochs
            .retain(|_, retirement| !matches!(retirement.pending.borrow().as_ref(), Some(Ok(()))));
    }
    /// Discard audio owned by an existing native session without creating a
    /// runtime or changing that session's other observations and targets.
    #[cfg(not(target_os = "windows"))]
    pub(crate) fn discard_audio(
        &self,
        epoch: NativeEpochId,
    ) -> BoxFuture<'static, Result<(), ToolError>> {
        let bound = self.sessions.get(&epoch).map(|bound| bound.session.clone());
        Box::pin(async move {
            if let Some(bound) = bound {
                bound
                    .discard_audio()
                    .await
                    .map_err(|error| ToolError::CleanupUnconfirmed(error.to_string()))?;
            }
            Ok(())
        })
    }

    #[cfg(not(target_os = "windows"))]
    pub(crate) fn audio_completion(
        &self,
        epoch: NativeEpochId,
    ) -> BoxFuture<'static, Result<AudioCompletion, ToolError>> {
        let bound = self.sessions.get(&epoch).map(|bound| bound.session.clone());
        Box::pin(async move {
            let bound = bound
                .ok_or_else(|| ToolError::Failed("Computer audio epoch is unavailable".into()))?;
            bound
                .audio_completion()
                .await
                .map(AudioCompletion::Embedded)
                .map_err(|error| ToolError::CleanupUnconfirmed(error.to_string()))
        })
    }

    pub async fn invoke(
        driver: &Arc<Mutex<Self>>,
        name: &str,
        input: Value,
        epoch: NativeEpochId,
        cancellation: &CancellationToken,
        language: Language,
        #[cfg(target_os = "windows")] invocation: &crate::InvocationContext<'_>,
    ) -> Result<CallResult, ToolError> {
        let result = Self::invoke_with_coordinates(
            driver,
            (name, input),
            epoch,
            cancellation,
            language,
            NativeCoordinates::Captured,
            #[cfg(target_os = "windows")]
            invocation,
        )
        .await?;
        #[cfg(target_os = "windows")]
        {
            Ok(result.value)
        }
        #[cfg(not(target_os = "windows"))]
        {
            Ok(result)
        }
    }

    #[cfg(not(target_os = "windows"))]
    pub(crate) async fn invoke_native_window_pixels(
        driver: &Arc<Mutex<Self>>,
        name: &str,
        input: Value,
        epoch: NativeEpochId,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<CallResult, ToolError> {
        Self::invoke_with_coordinates(
            driver,
            (name, input),
            epoch,
            cancellation,
            language,
            NativeCoordinates::WindowPixels,
        )
        .await
    }

    /// Match the selected Cua dispatch backend; DISPLAY alone is not XID proof.
    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    pub(crate) fn linux_x11_selected() -> bool {
        !platform_linux::wayland::is_wayland()
    }

    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    pub(crate) async fn observe_native_window(
        driver: &Arc<Mutex<Self>>,
        request: platform_linux::atspi::native_observation::NativeObservationRequest,
        options: cua_driver_sdk::NativeObservationOptions,
        epoch: NativeEpochId,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<CallResult, ToolError> {
        if !Self::linux_x11_selected() {
            return Err(ToolError::Failed("native_profile_requires_x11".into()));
        }
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed(
                "Computer Use observation cancelled".into(),
            ));
        }
        let bound = Self::bind_epoch(driver, epoch, language).await?;
        let session = bound.ready(language).await?;
        let result = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(ToolError::Failed("Computer Use observation cancelled".into())),
            result = session.observe_native_window(request, options) => result,
        }.map_err(|error| native_error(&error, language))?;
        native_input_result(result, language)
    }

    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    pub(crate) async fn input_native_window(
        driver: &Arc<Mutex<Self>>,
        request: platform_linux::input::native_window::NativeWindowInputRequest,
        epoch: NativeEpochId,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<CallResult, ToolError> {
        if !Self::linux_x11_selected() {
            return Err(ToolError::Failed("native_profile_requires_x11".into()));
        }
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed(
                "Computer Use cancelled before native input dispatch".into(),
            ));
        }
        let bound = Self::bind_epoch(driver, epoch, language).await?;
        let session = bound.ready(language).await?;
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed(
                "Computer Use cancelled before native input dispatch".into(),
            ));
        }
        let result = session
            .input_native_window(request)
            .await
            .map_err(|error| native_error(&error, language))?;
        native_input_result(result, language)
    }

    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    pub(crate) async fn click_native_element_window(
        driver: &Arc<Mutex<Self>>,
        request: platform_linux::input::native_element::NativeElementClickRequest,
        epoch: NativeEpochId,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<CallResult, ToolError> {
        if !Self::linux_x11_selected() {
            return Err(ToolError::Failed("native_profile_requires_x11".into()));
        }
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed(
                "Computer Use cancelled before native element dispatch".into(),
            ));
        }
        let bound = Self::bind_epoch(driver, epoch, language).await?;
        let session = bound.ready(language).await?;
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed(
                "Computer Use cancelled before native element dispatch".into(),
            ));
        }
        let result = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(ToolError::OutcomeUnknown("Computer Use native element invocation cancelled; input outcome unknown".into())),
            result = session.click_native_element_window(request) => result,
        }.map_err(|error| native_error(&error, language))?;
        native_element_result(result, language)
    }

    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    pub(crate) async fn scroll_native_element_window(
        driver: &Arc<Mutex<Self>>,
        request: platform_linux::input::native_element::NativeElementScrollRequest,
        epoch: NativeEpochId,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<CallResult, ToolError> {
        if !Self::linux_x11_selected() {
            return Err(ToolError::Failed("native_profile_requires_x11".into()));
        }
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed(
                "Computer Use cancelled before native element dispatch".into(),
            ));
        }
        let bound = Self::bind_epoch(driver, epoch, language).await?;
        let session = bound.ready(language).await?;
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed(
                "Computer Use cancelled before native element dispatch".into(),
            ));
        }
        let result = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(ToolError::OutcomeUnknown("Computer Use native element invocation cancelled; input outcome unknown".into())),
            result = session.scroll_native_element_window(request) => result,
        }.map_err(|error| native_error(&error, language))?;
        native_element_result(result, language)
    }

    #[cfg(target_os = "macos")]
    pub(crate) async fn capture_prepared_window(
        driver: &Arc<Mutex<Self>>,
        prepared: platform_macos::capture::FrozenWindowCapture,
        include_accessibility_tree: bool,
        epoch: NativeEpochId,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<CallResult, ToolError> {
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed(
                "Computer Use cancelled before capture dispatch".into(),
            ));
        }
        let bound = Self::bind_epoch(driver, epoch, language).await?;
        let session = bound.ready(language).await?;
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed(
                "Computer Use cancelled before capture dispatch".into(),
            ));
        }
        let result = session
            .capture_prepared_window(prepared, include_accessibility_tree)
            .await
            .map_err(|error| native_error(&error, language))?;
        if result.is_error {
            let code = result
                .error_code
                .as_deref()
                .unwrap_or("computer_use_refused");
            return Err(ToolError::Failed(format!(
                "{code}: {}",
                refusal(code, &result.text, language)
            )));
        }
        serde_json::from_str(&result.raw_json)
            .map_err(|error| ToolError::OutcomeUnknown(format!("invalid native result: {error}")))
    }

    #[cfg(target_os = "windows")]
    async fn invoke_windows(
        driver: &Arc<Mutex<Self>>,
        tool: (&str, Value),
        epoch: NativeEpochId,
        cancellation: &CancellationToken,
        language: Language,
        coordinates: NativeCoordinates,
        invocation: &crate::InvocationContext<'_>,
    ) -> Result<NativeWindowsCall<crate::desktop::worker::native_owner::NativeResult>, ToolError>
    {
        use crate::desktop::worker::native_owner::{NativeCoordinateFrame, NativeInvocationTarget};

        if cancellation.is_cancelled() {
            return Err(ToolError::Failed(
                "Computer Use cancelled before dispatch".into(),
            ));
        }
        let (owner, audio) = {
            let driver = driver.lock().await;
            if matches!(driver.state, State::Closing(_) | State::Closed) {
                return Err(ToolError::Failed("Computer Use Host is closing".into()));
            }
            (driver.native_owner.clone(), driver.audio_enabled)
        };
        let (coordinate_frame, expected) = match coordinates {
            NativeCoordinates::Captured => (NativeCoordinateFrame::Screenshot, None),
            NativeCoordinates::WindowPixels => (NativeCoordinateFrame::WindowPixels, None),
            NativeCoordinates::CapturedInGeneration(generation) => {
                (NativeCoordinateFrame::Screenshot, Some(generation))
            }
            NativeCoordinates::WindowFrame(generation, frame) => {
                (NativeCoordinateFrame::WindowFrame(frame), Some(generation))
            }
            NativeCoordinates::RawWindowObservation(generation) => (
                NativeCoordinateFrame::RawWindowObservation,
                Some(generation),
            ),
        };
        let reply = owner
            .invoke(
                tool,
                NativeInvocationTarget {
                    epoch,
                    expected,
                    coordinate_frame,
                },
                audio,
                cancellation,
                language,
                invocation,
            )
            .await?;
        Ok(NativeWindowsCall {
            value: reply.result,
            source: Some(reply.source),
        })
    }

    async fn invoke_with_coordinates(
        driver: &Arc<Mutex<Self>>,
        tool: (&str, Value),
        epoch: NativeEpochId,
        cancellation: &CancellationToken,
        language: Language,
        coordinates: NativeCoordinates,
        #[cfg(target_os = "windows")] invocation: &crate::InvocationContext<'_>,
    ) -> Result<CoordinateCall, ToolError> {
        let (name, input) = tool;
        if ![
            "list_apps",
            "list_windows",
            "native_list_windows",
            "native_list_apps",
            "native_launch_app",
            "native_secondary_action",
            "bring_to_front",
            "get_desktop_state",
            "get_window_state",
            "click",
            "type_text",
            "press_key",
            "scroll",
            "drag",
            "set_value",
            "launch_app",
            "element_bounds",
            #[cfg(target_os = "windows")]
            "bring_to_front",
            #[cfg(target_os = "windows")]
            "native_secondary_action",
            "start_audio_recording",
            "stop_audio_recording",
        ]
        .contains(&name)
        {
            return Err(ToolError::Failed("unsupported native operation".into()));
        }
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed(
                "Computer Use cancelled before dispatch".into(),
            ));
        }
        #[cfg(target_os = "macos")]
        if let Some(role) = match name {
            "list_apps" => Some(crate::desktop::worker::MacRole::ListApps),
            "list_windows" => Some(crate::desktop::worker::MacRole::ListWindows {
                pid: serde_json::from_value::<cua_driver_contract::ListWindowsInput>(input.clone())
                    .map_err(|error| ToolError::Failed(error.to_string()))?
                    .pid,
            }),
            _ => None,
        } {
            // Inventory must not initialize the serving Host's native runtime.
            driver.lock().await.admit_epoch(epoch)?;
            let inventory_cancellation = cancellation.clone();
            let result = tokio::task::spawn_blocking(move || {
                crate::desktop::worker::macos_finite(role, &|| {
                    inventory_cancellation.is_cancelled()
                })
            })
            .await
            .map_err(|error| {
                ToolError::Failed(format!("finite native inventory stopped: {error}"))
            })??;
            if cancellation.is_cancelled() {
                return Err(ToolError::Failed("Computer Use inventory cancelled".into()));
            }
            return Ok(CallResult {
                content: vec![],
                structured_content: Some(result),
            });
        }
        #[cfg(target_os = "windows")]
        let result = Self::invoke_windows(
            driver,
            (name, input),
            epoch,
            cancellation,
            language,
            coordinates,
            invocation,
        )
        .await?;
        #[cfg(not(target_os = "windows"))]
        let result = {
            let bound = Self::bind_epoch(driver, epoch, language).await?;
            let session = bound.ready(language).await?;
            if cancellation.is_cancelled() {
                return Err(ToolError::Failed(
                    "Computer Use cancelled before dispatch".into(),
                ));
            }
            // Every operation, including inventory whose schema has no `session`
            // field, uses the same bound SDK surface. Once dispatched, await its
            // result: dropping an FFI future is not evidence of settlement.
            match coordinates {
                NativeCoordinates::Captured => {
                    session.call_tool(name.into(), input.to_string()).await
                }
                NativeCoordinates::WindowPixels => {
                    session
                        .call_tool_with_native_window_pixels(name.into(), input.to_string())
                        .await
                }
            }
            .map_err(|error| native_error(&error, language))?
        };
        #[cfg(target_os = "windows")]
        {
            Ok(NativeWindowsCall {
                value: windows_native_result(result.value, language)?,
                source: result.source,
            })
        }
        #[cfg(not(target_os = "windows"))]
        {
            native_call_result(result, language)
        }
    }

    fn admit_epoch(&mut self, epoch: NativeEpochId) -> Result<(), ToolError> {
        self.reap_retired_epochs();
        if let Some(retirement) = self.retiring_epochs.get(&epoch) {
            return Err(retirement
                .pending
                .borrow()
                .as_ref()
                .and_then(|result| result.as_ref().err())
                .cloned()
                .unwrap_or_else(|| {
                    ToolError::CleanupUnconfirmed("native epoch is still closing".into())
                }));
        }
        if matches!(self.state, State::Closing(_) | State::Closed) {
            return Err(ToolError::Failed("Computer Use Session is closed".into()));
        }
        Ok(())
    }

    #[cfg(target_os = "windows")]
    pub(crate) async fn present_native_window(
        driver: &Arc<Mutex<Self>>,
        capture: &crate::preview::native::NativeCapture,
        authority: Arc<dyn crate::preview::ForegroundAuthority>,
        area: crate::preview::PresentationArea,
        cancellation: CancellationToken,
    ) -> Result<crate::preview::PresentationResult, ToolError> {
        let owner = {
            let mut current = driver.lock().await;
            current.admit_epoch(capture.native_epoch)?;
            current.native_owner.clone()
        };
        owner
            .present(
                &capture.windows_source,
                &capture.binding,
                capture.subject.clone(),
                authority,
                area,
                cancellation,
            )
            .await
    }
    #[cfg(not(target_os = "windows"))]
    pub(crate) async fn presentation_session(
        driver: &Arc<Mutex<Self>>,
        epoch: NativeEpochId,
        cancellation: &CancellationToken,
    ) -> Result<Arc<CuaDriverSession>, ToolError> {
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed("Computer presentation cancelled".into()));
        }
        let bound = Self::bind_epoch(driver, epoch, Language::EN).await?;
        let session = bound.ready(Language::EN).await?;
        let mut current = driver.lock().await;
        current.admit_epoch(epoch)?;
        if cancellation.is_cancelled()
            || !current
                .sessions
                .get(&epoch)
                .is_some_and(|current| Arc::ptr_eq(current, &bound))
        {
            return Err(ToolError::Failed(
                "Computer presentation epoch retired".into(),
            ));
        }
        Ok(session)
    }
    #[cfg(not(target_os = "windows"))]
    pub(crate) async fn check_presentation_session(
        driver: &Arc<Mutex<Self>>,
        epoch: NativeEpochId,
        session: &Arc<CuaDriverSession>,
    ) -> Result<(), ToolError> {
        let mut current = driver.lock().await;
        current.admit_epoch(epoch)?;
        if !current
            .sessions
            .get(&epoch)
            .is_some_and(|bound| Arc::ptr_eq(&bound.session, session))
        {
            return Err(ToolError::Failed(
                "Computer presentation session changed".into(),
            ));
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    async fn bind_epoch(
        driver: &Arc<Mutex<Self>>,
        epoch: NativeEpochId,
        language: Language,
    ) -> Result<Arc<BoundSession>, ToolError> {
        #[cfg(target_os = "macos")]
        crate::macos::ensure_background_process_async().await;
        let mut current = driver.lock().await;
        current.admit_epoch(epoch)?;
        if matches!(current.state, State::Idle) {
            current.state = State::Active(
                CuaDriver::create_configured(native_configuration(current.audio_enabled))
                    // No operation has been dispatched during construction. In
                    // particular, a non-interactive desktop is a known refusal.
                    .map_err(|error| ToolError::Failed(error.to_string()))?,
            );
        }
        let State::Active(sdk) = &current.state else {
            return Err(ToolError::Failed("Computer Use Session is closed".into()));
        };
        let sdk = Arc::clone(sdk);
        let session = match current.sessions.entry(epoch) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let session = sdk
                    .create_host_session(HostSessionOptions {
                        // SDK lifecycle tombstones belong to their original transport.
                        // A reset owns a fresh episode, never revives an old lease's ID.
                        public_session: format!("maka-{}", uuid::Uuid::new_v4()),
                        mode: SessionPermissionMode::Standard,
                        capability_manifest_path: None,
                    })
                    .map_err(|error| native_error(&error, language))?;
                entry.insert(Arc::new(BoundSession {
                    session,
                    started: OnceCell::new(),
                    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
                    native_turns: Mutex::new(Default::default()),
                }))
            }
        };
        Ok(Arc::clone(session))
    }

    /// Host calls this after all Session resources retire.
    pub async fn close(&mut self) -> Result<(), ToolError> {
        let driver = match std::mem::replace(&mut self.state, State::Closing(None)) {
            State::Idle => None,
            #[cfg(not(target_os = "windows"))]
            State::Active(driver) => Some(driver),
            State::Closing(Some(driver)) => Some(driver),
            State::Closing(None) => None,
            State::Closed => {
                self.state = State::Closed;
                return Ok(());
            }
        };
        self.state = State::Closing(driver.clone());
        let mut failures = Vec::new();
        let epochs: Vec<_> = self.retiring_epochs.keys().copied().collect();
        for epoch in epochs {
            let pending = self.retiring_epochs[&epoch].pending.clone();
            #[cfg(all(target_os = "linux", not(target_env = "musl")))]
            let pending = if pending.borrow().as_ref().is_some_and(Result::is_err) {
                self.retry_failed_raw_retirement(epoch)
            } else {
                pending.clone()
            };
            if let Err(error) = observe_retirement(pending).await {
                failures.push(error.to_string());
            }
        }
        #[cfg(target_os = "macos")]
        for record in self.mac_controllers.values() {
            if let Err(error) = record.controller.close().await {
                failures.push(error.to_string());
            }
        }
        #[cfg(target_os = "windows")]
        if let Err(error) = self.native_owner.close().await {
            failures.push(error.to_string());
        }
        if let Err(error) = self.windows.close().await {
            failures.push(error.to_string());
        }
        if let Err(error) = self.cursors.stop().await {
            failures.push(error.to_string());
        }
        if !failures.is_empty() {
            return Err(ToolError::CleanupUnconfirmed(failures.join("; ")));
        }
        if let Some(driver) = driver {
            driver
                .shutdown()
                .await
                .map_err(|error| ToolError::CleanupUnconfirmed(error.to_string()))?;
        }
        self.sessions.clear();
        self.retiring_epochs.clear();
        #[cfg(all(target_os = "linux", not(target_env = "musl")))]
        self.native_input.lock().await.take();
        #[cfg(target_os = "macos")]
        self.mac_controllers.clear();
        self.state = State::Closed;
        Ok(())
    }
}

#[cfg(target_os = "windows")]
fn windows_native_result(
    result: crate::desktop::worker::native_owner::NativeResult,
    language: Language,
) -> Result<CallResult, ToolError> {
    if result.is_error {
        let code = result
            .error_code
            .as_deref()
            .unwrap_or("computer_use_refused");
        let message = format!("{code}: {}", refusal(code, &result.text, language));
        return Err(if code == "native_interruption_cleanup_unconfirmed" {
            ToolError::CleanupUnconfirmed(message)
        } else if matches!(code, "input_outcome_unknown" | "action_outcome_mismatch") {
            ToolError::OutcomeUnknown(message)
        } else {
            ToolError::Failed(message)
        });
    }
    serde_json::from_str(&result.raw_json)
        .map_err(|error| ToolError::OutcomeUnknown(format!("invalid native result: {error}")))
}

async fn close_retired_sdk_session(session: Arc<CuaDriverSession>) -> Result<(), DriverError> {
    let ended = session
        .end_session(cua_driver_contract::EndSessionInput { session: None })
        .await;
    session.close();
    match ended {
        Ok(_) | Err(DriverError::Shutdown) => Ok(()),
        Err(DriverError::Tool { error_code, .. })
            if matches!(
                error_code.as_str(),
                "permission_denied" | "session_ended" | "authorization_revoked"
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

#[cfg(not(target_os = "windows"))]
fn native_call_result(
    result: cua_driver_sdk::ToolResult,
    language: Language,
) -> Result<CallResult, ToolError> {
    if result.is_error {
        let code = result
            .error_code
            .as_deref()
            .unwrap_or("computer_use_refused");
        let message = refusal(code, &result.text, language);
        let message = format!("{code}: {message}");
        return Err(if code == "native_interruption_cleanup_unconfirmed" {
            ToolError::CleanupUnconfirmed(message)
        } else if matches!(
            code,
            "input_outcome_unknown" | "action_outcome_mismatch" | "native_launch_outcome_unknown"
        ) {
            ToolError::OutcomeUnknown(message)
        } else {
            ToolError::Failed(message)
        });
    }
    serde_json::from_str(&result.raw_json)
        .map_err(|error| ToolError::OutcomeUnknown(format!("invalid native result: {error}")))
}

#[cfg(target_os = "macos")]
fn native_identity_error(error: std::num::TryFromIntError) -> ToolError {
    ToolError::Failed(format!(
        "native process identity cannot be represented: {error}"
    ))
}

#[cfg(any(
    target_os = "macos",
    all(target_os = "linux", not(target_env = "musl"))
))]
fn native_input_result(
    result: cua_driver_sdk::ToolResult,
    language: Language,
) -> Result<CallResult, ToolError> {
    if result.is_error {
        let code = result
            .error_code
            .as_deref()
            .unwrap_or("computer_use_refused");
        #[cfg(all(target_os = "linux", not(target_env = "musl")))]
        if matches!(code, "point_outside_window" | "incomplete_point") {
            #[derive(serde::Deserialize)]
            struct NativeErrorEffect {
                effect: cua_driver_contract::ActionEffect,
            }
            let effect = result
                .structured_json
                .as_deref()
                .and_then(|value| serde_json::from_str::<NativeErrorEffect>(value).ok())
                .map(|value| value.effect);
            let message = match code {
                "incomplete_point" => crate::linux_input::Error::IncompleteScrollPoint.to_string(),
                _ => crate::linux_input::Error::OutsideWindow.to_string(),
            };
            return Err(
                if effect == Some(cua_driver_contract::ActionEffect::Refused) {
                    ToolError::Failed(message)
                } else {
                    ToolError::OutcomeUnknown(message)
                },
            );
        }
        let message = format!("{code}: {}", refusal(code, &result.text, language));
        return Err(
            if matches!(
                code,
                "input_outcome_unknown"
                    | "action_outcome_mismatch"
                    | "typed_output_mismatch"
                    | "tool_output_invalid"
            ) {
                ToolError::OutcomeUnknown(message)
            } else {
                ToolError::Failed(message)
            },
        );
    }
    serde_json::from_str(&result.raw_json)
        .map_err(|error| ToolError::OutcomeUnknown(format!("invalid native result: {error}")))
}

#[cfg(all(target_os = "linux", not(target_env = "musl")))]
fn native_element_result(
    result: cua_driver_sdk::ToolResult,
    language: Language,
) -> Result<CallResult, ToolError> {
    if result.is_error
        && matches!(
            result.error_code.as_deref(),
            Some("input_preparation_failed" | "input_outcome_unknown")
        )
    {
        #[derive(serde::Deserialize)]
        struct NativeEffect {
            effect: cua_driver_contract::ActionEffect,
        }
        let refused = result.error_code.as_deref() == Some("input_preparation_failed")
            && result
                .structured_json
                .as_deref()
                .and_then(|value| serde_json::from_str::<NativeEffect>(value).ok())
                .is_some_and(|value| value.effect == cua_driver_contract::ActionEffect::Refused);
        return Err(if refused {
            ToolError::Failed(result.text)
        } else {
            ToolError::OutcomeUnknown(result.text)
        });
    }
    native_input_result(result, language)
}

fn adapt_repl_refusal(code: &str, reason: &str) -> String {
    let mut message: String = reason.chars().take(8192).collect();
    if message.contains(r#"delivery_mode:"foreground""#) {
        message = message.replace(
            r#"delivery_mode:"foreground""#,
            r#"{ deliveryMode: "foreground" }"#,
        );
    }
    match code {
        "target_occluded" => {
            message.push_str(
                r#" (In cua_repl: use app.click(index) from getAXState(), dismiss the popup, or retry the original coordinate action with { deliveryMode: "foreground" }.)"#,
            );
        }
        "no_focused_text_input" => {
            message.push_str(
                " (In cua_repl: either focus the input first with app.click(index) or app.click([x, y]) and then call app.typeText(text), or write directly with app.setValue(index, value).)",
            );
        }
        _ => {}
    }
    message
}

fn refusal(code: &str, reason: &str, language: Language) -> String {
    if code.starts_with("background_unavailable") {
        return format!(
            "{}\n{}",
            adapt_repl_refusal(code, reason),
            crate::language::background_unavailable(language)
        );
    }
    let terminal = matches!(code, "session_ended" | "authorization_revoked")
        // The pinned SDK reports expiry under permission_denied, without a
        // structured subcode. Keep this adaptation at its native boundary;
        // ordinary permission refusals must not imply that reset grants access.
        || (code == "permission_denied" && reason.contains("authorization context expired"));
    let mut message = adapt_repl_refusal(code, reason);
    if terminal {
        message.push_str(crate::language::terminal(language));
    }
    message
}

pub(crate) fn native_error(error: &DriverError, language: Language) -> ToolError {
    match error {
        DriverError::Shutdown => ToolError::Failed(crate::language::inactive(language).into()),
        DriverError::ActionInterrupted {
            completion: ActionCompletion::NotStarted,
            reason,
        } => ToolError::Failed(reason.clone()),
        DriverError::ActionInterrupted { reason, .. } => ToolError::OutcomeUnknown(reason.clone()),
        DriverError::Transport { .. }
        | DriverError::Protocol { .. }
        | DriverError::Worker { .. }
        | DriverError::Remote { .. } => ToolError::OutcomeUnknown(error.to_string()),
        error => ToolError::Failed(error.to_string()),
    }
}

#[cfg(test)]
mod refusal_tests {
    use super::refusal;
    use maka_agent_facts::language::Language;

    #[test]
    fn refusal_adapts_raw_driver_hints_to_cua_repl_api() {
        let occluded = refusal(
            "target_occluded",
            r#"Background pointer press refused: use delivery_mode:"foreground"."#,
            Language::EN,
        );
        assert!(occluded.contains(r#"{ deliveryMode: "foreground" }"#));
        assert!(occluded.contains(
            r#"retry the original coordinate action with { deliveryMode: "foreground" }"#
        ));
        assert!(!occluded.contains(r#"delivery_mode:"foreground""#));

        let unfocused = refusal(
            "no_focused_text_input",
            "Pass the field's element_token, or x,y to focus it first.",
            Language::EN,
        );
        assert!(unfocused.contains("either focus the input first with app.click(index)"));
        assert!(unfocused.contains("or write directly with app.setValue(index, value)"));
    }
}
