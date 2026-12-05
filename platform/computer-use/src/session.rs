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

mod native_computer;
mod preview;

#[cfg(target_os = "windows")]
use crate::driver::native_computer::RawTool;
use crate::{driver::Driver, protocol::*};
use cua_driver_contract::{
    AppInfo, ListAppsOutput, ListWindowsOutput, WindowInfo, WindowStateOutput,
};
use maka_agent_facts::capability::CallResult;
use maka_agent_facts::capability::ContentBlock;
use maka_agent_facts::language::Language;
use maka_agent_facts::tools::ToolError;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::HashMap;
use tokio_util::sync::CancellationToken;

/// Native targets and observation identities have one Session owner. REPL
/// objects contain only random handles; the Host supplies current admission.
pub struct Session {
    raw_computer: native_computer::RawComputer,
    native: std::sync::Arc<tokio::sync::Mutex<Driver>>,
    epoch: crate::desktop::NativeEpochId,
    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    linux_ids: crate::linux_ax::ElementIds,
    targets: HashMap<String, Target>,
    id: Option<String>,
    state: EpochState,
    browsers: crate::browser::Browsers,
    owner: crate::desktop::SessionOwner,
    audio: Option<(
        (String, String, crate::ExecutionCorrelation),
        crate::driver::AudioCompletion,
    )>,
}

enum EpochState {
    Open,
    Closing,
    Closed,
}
struct Target {
    #[cfg(target_os = "windows")]
    windows_source: Option<crate::desktop::worker::native_owner::NativePresentationSource>,
    #[cfg(target_os = "macos")]
    macos: Option<crate::macos::controller::Window>,
    #[cfg(target_os = "macos")]
    page_frame: Option<crate::macos::page_scroll::PageFrame>,
    window: WindowInfo,
    process: String,
    snapshot: Option<WindowStateOutput>,
    capture: Option<String>,
    previous: Option<String>,
}
impl Session {
    pub(crate) fn with_owner(
        native: std::sync::Arc<tokio::sync::Mutex<Driver>>,
        epoch: crate::desktop::NativeEpochId,
        owner: crate::desktop::SessionOwner,
    ) -> Self {
        owner.preview().open_epoch(epoch);
        Self {
            raw_computer: Default::default(),
            native: native.clone(),
            epoch,
            #[cfg(all(target_os = "linux", not(target_env = "musl")))]
            linux_ids: crate::linux_ax::ElementIds::default(),
            targets: HashMap::new(),
            id: None,
            state: EpochState::Open,
            browsers: crate::browser::Browsers::with_epoch(
                native,
                owner.browser_owner(),
                epoch,
                owner.cursor_handle(),
            ),
            owner,
            audio: None,
        }
    }

    pub(crate) fn preview_binding(
        &self,
    ) -> (
        crate::desktop::NativeEpochId,
        crate::preview::PreviewRegistry,
    ) {
        (self.epoch, self.owner.preview())
    }

    /// Internal service path for a retained page event, never a model command.
    pub(crate) async fn adopt_browser_lease_child(
        &mut self,
        request: crate::BrowserLeaseChildRequest,
        invocation: &crate::InvocationContext<'_>,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<Value, ToolError> {
        if !matches!(self.state, EpochState::Open) {
            return Err(failed("Computer Use Session is closed"));
        }
        self.owner.ensure_open()?;
        if self.id.as_deref() != Some(invocation.session())
            || request.turn_id != invocation.turn()
            || &request.execution != invocation.execution_correlation()
            || request.native_epoch != self.epoch.to_string()
            || invocation.operation_id().is_none_or(str::is_empty)
        {
            return Err(failed(
                "Browser lease-child service changed its actual Session/turn/epoch",
            ));
        }
        let cursor = self.owner.cursor();
        let response = self
            .browsers
            .adopt_extension_popup(request, invocation, &cursor, cancellation, language)
            .await?;
        if let Some(value) = response.get("handle") {
            let Handle::Tab(handle) = serde_json::from_value(value.clone()).map_err(failed)? else {
                unreachable!("popup adoption returns a tab")
            };
            self.browsers
                .publish_preview(&handle, &self.owner.preview(), invocation);
        }
        Ok(response)
    }

    async fn invoke_native(
        &self,
        name: &str,
        input: Value,
        cancellation: &CancellationToken,
        language: Language,
        #[cfg(target_os = "windows")] invocation: &crate::InvocationContext<'_>,
    ) -> Result<CallResult, ToolError> {
        Driver::invoke(
            &self.native,
            name,
            input,
            self.epoch,
            cancellation,
            language,
            #[cfg(target_os = "windows")]
            invocation,
        )
        .await
    }

    #[cfg(not(target_os = "windows"))]
    async fn invoke_native_window_pixels(
        &self,
        name: &str,
        input: Value,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<CallResult, ToolError> {
        Driver::invoke_native_window_pixels(
            &self.native,
            name,
            input,
            self.epoch,
            cancellation,
            language,
        )
        .await
    }
    pub(crate) fn target_label(&self, handle: &Handle) -> Option<&str> {
        match handle {
            Handle::App(id) => self
                .targets
                .get(id)
                .map(|target| target.window.app_name.as_str()),
            Handle::Tab(id) => self.browsers.target_label(id),
        }
    }
    pub fn configure_browsers(
        &mut self,
        connections: Vec<maka_capabilities::computer::BrowserConnection>,
        language: Language,
    ) -> Result<(), ToolError> {
        self.browsers.configure(connections, language)
    }
    /// Resolve the app's consent subject without reading AX or launching it.
    pub async fn permission_subject(
        &mut self,
        command: &Command,
        session: &str,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<Option<crate::ComputerAppTarget>, ToolError> {
        if cancellation.is_cancelled() {
            return Err(failed("Computer Use cancelled before app resolution"));
        }
        if !matches!(self.state, EpochState::Open) {
            return Err(failed("Computer Use Session is closed"));
        }
        self.owner.ensure_open()?;
        if self.id.as_deref().is_some_and(|id| id != session) {
            return Err(failed("Computer Use Session identity mismatch"));
        }
        #[cfg(target_os = "macos")]
        {
            use crate::macos::permission_subject::Request;
            let request = match command {
                Command::GetApp {
                    target: AppReference::Name(name),
                } => Request::Name(name.clone()),
                Command::NativeComputer {
                    call: NativeComputerCall::Invoke { operation, args },
                } if !matches!(operation, NativeComputerMethod::ListApps) => {
                    let input = args.first().unwrap_or(&Value::Null);
                    let name = input
                        .get("app")
                        .and_then(Value::as_str)
                        .filter(|name| !name.trim().is_empty())
                        .ok_or_else(|| {
                            failed("Computer Use app approval requires a non-empty app")
                        })?;
                    Request::RawApp(name.into())
                }
                Command::GetApp {
                    target: AppReference::Window { window_id },
                } => Request::Window {
                    window_id: *window_id,
                    expected_process: None,
                },
                Command::Observe {
                    handle: Handle::App(handle),
                    ..
                }
                | Command::Action {
                    handle: Handle::App(handle),
                    ..
                } => {
                    let target = self
                        .targets
                        .get(handle)
                        .ok_or_else(|| failed("stale_target: bind the app again"))?;
                    Request::Window {
                        window_id: target.window.window_id,
                        expected_process: Some((
                            target
                                .window
                                .pid
                                .ok_or_else(|| failed("window process identity unavailable"))?,
                            target.process.clone(),
                        )),
                    }
                }
                _ => return Ok(None),
            };
            let target = tokio::task::spawn_blocking(move || request.resolve(language))
                .await
                .map_err(failed)??;
            if cancellation.is_cancelled() {
                return Err(failed("Computer Use cancelled during app resolution"));
            }
            Ok(Some(target))
        }
        #[cfg(target_os = "windows")]
        if let Command::NativeComputer {
            call: NativeComputerCall::Invoke { operation, args },
        } = command
        {
            let input = native_computer::windows_permission_input(*operation, args)?;
            if let Some(window) = input {
                let target = tokio::task::spawn_blocking(move || {
                    crate::windows_permission_subject::resolve_window(window, language)
                })
                .await
                .map_err(failed)??;
                if cancellation.is_cancelled() {
                    return Err(failed("Computer Use cancelled during app resolution"));
                }
                return Ok(Some(target));
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (command, language);
            Ok(None)
        }
    }
    pub async fn invoke(
        &mut self,
        command: Command,
        invocation: &crate::InvocationContext<'_>,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<Value, ToolError> {
        self.prepare_invoke(command, invocation, cancellation, language)
            .await?
            .wait()
            .await
    }

    /// Arm deferred browser waits before the caller releases its Session lock.
    // Keep operation future sizes out of the enclosing desktop/Host poll stack.
    pub fn prepare_invoke<'a>(
        &'a mut self,
        command: Command,
        invocation: &'a crate::InvocationContext<'_>,
        cancellation: &'a CancellationToken,
        language: Language,
    ) -> futures_util::future::BoxFuture<'a, Result<crate::InvocationCompletion, ToolError>> {
        match command {
            Command::BrowserWait { handle, operation } => Box::pin(async move {
                self.admit_invocation(invocation.session(), cancellation)?;
                self.browsers
                    .prepare_wait(handle, operation, invocation, cancellation, language)
                    .await
            }),
            Command::BrowserFileChooserWait { handle, options } => Box::pin(async move {
                self.admit_invocation(invocation.session(), cancellation)?;
                self.browsers
                    .prepare_file_chooser(handle, options, invocation, cancellation, language)
                    .await
            }),
            Command::BrowserDownloadWait { handle, options } => Box::pin(async move {
                self.admit_invocation(invocation.session(), cancellation)?;
                self.browsers
                    .prepare_download(handle, options, invocation, cancellation, language)
                    .await
            }),
            command => Box::pin(async move {
                self.invoke_immediate(command, invocation, cancellation, language)
                    .await
                    .map(crate::InvocationCompletion::ready)
            }),
        }
    }

    fn admit_invocation(
        &mut self,
        session: &str,
        cancellation: &CancellationToken,
    ) -> Result<(), ToolError> {
        if cancellation.is_cancelled() {
            return Err(failed("Computer Use cancelled before dispatch"));
        }
        if !matches!(self.state, EpochState::Open) {
            return Err(failed("Computer Use Session is closed"));
        }
        self.owner.ensure_open()?;
        if self.id.as_deref().is_some_and(|id| id != session) {
            return Err(failed("Computer Use Session identity mismatch"));
        }
        self.id.get_or_insert_with(|| session.into());
        Ok(())
    }

    async fn invoke_immediate(
        &mut self,
        command: Command,
        invocation: &crate::InvocationContext<'_>,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<Value, ToolError> {
        if let Command::BrowserRelease { browser_id } = &command {
            self.browsers
                .retire_browser_preview(browser_id, &self.owner.preview());
        }
        let bound = command.bound_handle().map(|handle| match handle {
            Handle::App(id) => Handle::App(id.clone()),
            Handle::Tab(id) => Handle::Tab(id.clone()),
        });
        let binds_target = matches!(
            &command,
            Command::GetApp { .. }
                | Command::GetTab { .. }
                | Command::CreateBrowserTab { .. }
                | Command::BrowserTab { .. }
                | Command::BrowserSelectedTab { .. }
                | Command::BrowserUserClaimTab { .. }
        );
        let result = self
            .invoke_in_turn(command, invocation, cancellation, language)
            .await;
        if let Ok(value) = &result {
            let returned = if binds_target {
                value
                    .get("handle")
                    .cloned()
                    .map(serde_json::from_value::<Handle>)
                    .transpose()
                    .map_err(failed)?
            } else {
                None
            };
            if let Some(handle) = returned.or(bound) {
                match handle {
                    Handle::App(id) => self.publish_native_preview(&id, invocation),
                    Handle::Tab(id) => {
                        self.browsers
                            .publish_preview(&id, &self.owner.preview(), invocation)
                    }
                }
            }
        }
        #[cfg(target_os = "macos")]
        if let Err(error) = result {
            return Err(
                tokio::task::spawn_blocking(move || crate::macos::tcc::explain(error))
                    .await
                    .map_err(failed)?,
            );
        }
        result
    }

    async fn invoke_in_turn(
        &mut self,
        command: Command,
        invocation: &crate::InvocationContext<'_>,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<Value, ToolError> {
        let session = invocation.session();
        self.admit_invocation(session, cancellation)?;
        let cursor = self.owner.cursor();
        let mut result = match command {
            Command::NativeComputer { call } => {
                self.native_computer(call, invocation, cancellation, language)
                    .await
            }
            Command::ReadDocumentation { name } => crate::language::topic(language, &name)
                .map(|text| json!(text))
                .ok_or_else(|| failed(format!("Documentation is not available: {name}"))),
            Command::StartAudioRecording { options } => {
                #[cfg(target_os = "windows")]
                {
                    let (started, completion) = Driver::start_windows_audio(
                        &self.native,
                        serde_json::to_value(options).map_err(failed)?,
                        self.epoch,
                        cancellation,
                        language,
                        invocation,
                    )
                    .await?;
                    self.audio = Some((
                        (
                            invocation.session().to_owned(),
                            invocation.turn().to_owned(),
                            invocation.execution_correlation().clone(),
                        ),
                        completion,
                    ));
                    Ok(started.structured_content.unwrap_or(Value::Null))
                }
                #[cfg(not(target_os = "windows"))]
                {
                    let started = self
                        .invoke_native(
                            "start_audio_recording",
                            serde_json::to_value(options).map_err(failed)?,
                            cancellation,
                            language,
                        )
                        .await?;
                    let snapshot = self.native.lock().await.audio_completion(self.epoch);
                    match snapshot.await {
                        Ok(completion) => {
                            self.audio = Some((
                                (
                                    invocation.session().to_owned(),
                                    invocation.turn().to_owned(),
                                    invocation.execution_correlation().clone(),
                                ),
                                completion,
                            ))
                        }
                        Err(snapshot) => {
                            return match self.discard_audio().await {
                                Ok(()) => Err(failed(format!(
                                    "Computer audio startup was stopped because its completion could not be bound: {snapshot}"
                                ))),
                                Err(cleanup) => Err(ToolError::CleanupUnconfirmed(format!(
                                    "Computer audio completion could not be bound: {snapshot}; startup cleanup: {cleanup}"
                                ))),
                            };
                        }
                    }
                    Ok(started.structured_content.unwrap_or(Value::Null))
                }
            }
            Command::StopAudioRecording => {
                let stopped = self
                    .invoke_native(
                        "stop_audio_recording",
                        json!({}),
                        cancellation,
                        language,
                        #[cfg(target_os = "windows")]
                        invocation,
                    )
                    .await?;
                self.audio = None;
                Ok(stopped.structured_content.unwrap_or(Value::Null))
            }
            Command::ConfigureCursor { options } => {
                let cursor = self.owner.configure_cursor(options)?;
                let browsers = self.browsers.configure_cursor(&cursor, invocation).await;
                let mut native = self.native.lock().await;
                let cursor = self.owner.cursor();
                let native = native.cursors.configure(&cursor).await;
                Ok(json!({"settings":cursor,"native":native,"browsers":browsers}))
            }
            Command::CursorState { .. } => {
                let native = self.native.lock().await.cursors.state(&cursor).await;
                Ok(
                    json!({"settings":cursor,"native":native,"browsers":self.browsers.cursor_state(&cursor, crate::browser::BrowserCall::new(invocation, cancellation, language)).await?}),
                )
            }
            Command::ListApps { .. } => {
                self.apps(
                    session,
                    cancellation,
                    language,
                    #[cfg(target_os = "windows")]
                    invocation,
                )
                .await
            }
            Command::ListWindows { options } => {
                let windows = self
                    .windows(
                        options.pid,
                        cancellation,
                        language,
                        #[cfg(target_os = "windows")]
                        invocation,
                    )
                    .await?;
                Ok(json!(
                    window_rows(windows, language)
                        .await?
                        .into_iter()
                        .map(|(_, row)| row)
                        .collect::<Vec<_>>()
                ))
            }
            Command::GetState { .. } => {
                let (browsers, mut errors) = self.browsers.state().await;
                let apps = match self
                    .apps(
                        session,
                        cancellation,
                        language,
                        #[cfg(target_os = "windows")]
                        invocation,
                    )
                    .await
                {
                    Ok(apps) => apps,
                    Err(error) => {
                        errors.push(error.to_string());
                        json!([])
                    }
                };
                Ok(json!({"apps": apps, "browsers": browsers, "errors":errors}))
            }
            Command::LaunchApp { app } => {
                if !cfg!(target_os = "windows") {
                    return Err(failed(
                        "unsupported: explicit native app launch is Windows-only",
                    ));
                }
                let apps: ListAppsOutput = decode(
                    self.invoke_native(
                        "list_apps",
                        json!({}),
                        cancellation,
                        language,
                        #[cfg(target_os = "windows")]
                        invocation,
                    )
                    .await?,
                )?;
                let args = launch_args(&app, &apps.apps, language)?;
                let launched = self
                    .invoke_native(
                        "launch_app",
                        args,
                        cancellation,
                        language,
                        #[cfg(target_os = "windows")]
                        invocation,
                    )
                    .await?;
                Ok(launched.structured_content.unwrap_or(Value::Null))
            }
            Command::GetApp { target } => {
                #[cfg(target_os = "macos")]
                crate::macos::require_desktop().await?;
                #[cfg(target_os = "macos")]
                let expected = invocation.app_target().cloned();
                #[cfg(target_os = "macos")]
                let target = match (target, expected.as_ref()) {
                    (AppReference::Name(_), Some(expected)) => {
                        AppReference::Name(expected.display.app_path.clone())
                    }
                    (AppReference::Window { window_id }, Some(expected)) => {
                        if !expected
                            .binding
                            .as_ref()
                            .is_some_and(|binding| binding.window_id == window_id)
                        {
                            return Err(failed(
                                "approved window binding does not match this request",
                            ));
                        }
                        AppReference::Window { window_id }
                    }
                    (target, None) => target,
                };
                #[cfg(target_os = "macos")]
                let pid = expected
                    .as_ref()
                    .and_then(|target| target.binding.as_ref())
                    .map(|binding| binding.pid);
                #[cfg(not(target_os = "macos"))]
                let pid = None;
                let windows = self
                    .windows(
                        pid,
                        cancellation,
                        language,
                        #[cfg(target_os = "windows")]
                        invocation,
                    )
                    .await?;
                #[cfg(target_os = "macos")]
                let windows = if let Some(binding) = expected
                    .as_ref()
                    .and_then(|expected| expected.binding.as_ref())
                {
                    windows
                        .into_iter()
                        .filter(|window| {
                            window.window_id == binding.window_id && window.pid == Some(binding.pid)
                        })
                        .collect()
                } else {
                    windows
                };
                let candidates: Vec<_> = match target {
                    AppReference::Window { window_id } => windows
                        .into_iter()
                        .filter(|w| w.window_id == window_id)
                        .collect(),
                    AppReference::Name(name) => {
                        let apps: ListAppsOutput = decode(
                            self.invoke_native(
                                "list_apps",
                                json!({}),
                                cancellation,
                                language,
                                #[cfg(target_os = "windows")]
                                invocation,
                            )
                            .await?,
                        )?;
                        #[cfg(target_os = "macos")]
                        let pids = {
                            let expected = expected.clone();
                            let name = name.clone();
                            tokio::task::spawn_blocking(move || {
                                crate::macos::permission_subject::matching_processes(
                                    &name,
                                    &apps.apps,
                                    expected.as_ref(),
                                )
                            })
                            .await
                            .map_err(failed)??
                        };
                        #[cfg(not(target_os = "macos"))]
                        let pids: Vec<_> = apps
                            .apps
                            .iter()
                            .filter(|a| {
                                a.name.eq_ignore_ascii_case(&name)
                                    || a.bundle_id.as_deref() == Some(&name)
                                    || a.launch_path.as_deref() == Some(&name)
                            })
                            .map(|a| a.pid)
                            .collect();
                        let selected: Vec<_> = windows
                            .into_iter()
                            .filter(|w| w.pid.is_some_and(|pid| pids.contains(&pid)))
                            .collect();
                        #[cfg(target_os = "macos")]
                        if selected.is_empty() {
                            let approved = match &expected {
                                Some(approved) if approved.binding.is_some() => {
                                    return Err(failed(
                                        "stale_target: approved window is no longer available",
                                    ));
                                }
                                Some(approved) => approved.clone(),
                                None => tokio::task::spawn_blocking(move || {
                                    crate::macos::permission_subject::Request::RawApp(name)
                                        .resolve(language)
                                })
                                .await
                                .map_err(failed)??,
                            };
                            self.launch_mac_windows(&approved, cancellation, language)
                                .await?
                        } else {
                            selected
                        }
                        #[cfg(not(target_os = "macos"))]
                        selected
                    }
                };
                if candidates.len() != 1 {
                    let windows = window_rows(candidates, language)
                        .await?
                        .into_iter()
                        .filter(|(_, row)| row["bindable"].as_bool() == Some(true))
                        .map(|(_, row)| row)
                        .collect::<Vec<_>>();
                    let windows = json!(windows).to_string();
                    return Err(failed(
                        crate::language::i18n_catalog::desktop::app_selection_requires_window(
                            language, &windows,
                        ),
                    ));
                }
                let window = candidates.into_iter().next().unwrap();
                let pid = window
                    .pid
                    .ok_or_else(|| failed("window process identity unavailable"))?;
                let process = crate::identity::process(pid)?;
                #[cfg(target_os = "macos")]
                let macos = {
                    let id = window.window_id;
                    let expected = expected.clone();
                    let generation = process.clone();
                    tokio::task::spawn_blocking(move || {
                        if let Some(expected) = expected {
                            crate::macos::permission_subject::verify_window(
                                &expected,
                                pid,
                                id,
                                &generation,
                                language,
                            )?;
                        }
                        if crate::identity::process(pid)? != generation {
                            return Err(failed(
                                "stale_target: application process changed during binding",
                            ));
                        }
                        Ok::<(), ToolError>(())
                    })
                    .await
                    .map_err(failed)??;
                    let controller = Driver::mac_controller(
                        &self.native,
                        i32::try_from(pid).map_err(failed)?,
                        &process,
                    )
                    .await?;
                    Some(
                        controller
                            .bind_window(self.epoch, u32::try_from(id).map_err(failed)?)
                            .await?,
                    )
                };
                let handle = uuid::Uuid::new_v4().to_string();
                self.targets.insert(
                    handle.clone(),
                    Target {
                        #[cfg(target_os = "windows")]
                        windows_source: None,
                        #[cfg(target_os = "macos")]
                        macos,
                        #[cfg(target_os = "macos")]
                        page_frame: None,
                        window,
                        process,
                        snapshot: None,
                        capture: None,
                        previous: None,
                    },
                );
                let mut state = match self
                    .observe(
                        &handle,
                        (ObservationKind::Ax, false),
                        session,
                        cancellation,
                        language,
                        #[cfg(target_os = "windows")]
                        invocation,
                    )
                    .await
                {
                    Ok(value) => value,
                    Err(error) => {
                        return Err(self.retire_failed_target(&handle, error).await);
                    }
                };
                let bound = self
                    .targets
                    .get(&handle)
                    .expect("observed target remains bound");
                let mut result = json!({"handle":Handle::App(handle.clone()),"kind":"app","state":state["state"],"binding":{"pid":bound.window.pid,"windowId":bound.window.window_id,"processGeneration":bound.process}});
                if let Some(native_ax) = state
                    .as_object_mut()
                    .and_then(|state| state.remove("nativeAX"))
                {
                    result["nativeAX"] = native_ax;
                }
                Ok(result)
            }
            Command::Observe {
                handle: Handle::App(handle),
                kind,
                options,
            } => {
                validate_native_observation(crate::desktop::local_platform(), kind, &options)?;
                let result = self
                    .observe(
                        &handle,
                        (kind, !options.disable_diffing),
                        session,
                        cancellation,
                        language,
                        #[cfg(target_os = "windows")]
                        invocation,
                    )
                    .await;
                if result.is_err()
                    && let Some(target) = self.targets.get_mut(&handle)
                {
                    target.invalidate_observation();
                    #[cfg(target_os = "macos")]
                    if let Some(window) = target.macos.as_ref()
                        && let Err(cleanup) = window.clear().await
                    {
                        return result.map_err(|error| {
                            ToolError::CleanupUnconfirmed(format!(
                                "{error}; native observation cleanup: {cleanup}"
                            ))
                        });
                    }
                }
                result
            }
            Command::Action {
                handle: Handle::App(handle),
                action,
            } => {
                self.action(&handle, action, session, cancellation, language, invocation)
                    .await
            }
            Command::Action {
                handle: Handle::Tab(_),
                action: Action::BringToFront,
            } => Err(failed("bringToFront requires a bound native application")),
            command => self
                .browsers
                .invoke(command, invocation, &cursor, cancellation, language)
                .await
                .map_err(|error| crate::browser::with_unknown_guidance(error, language)),
        }?;
        if result
            .get("effect")
            .and_then(Value::as_str)
            .is_some_and(|effect| {
                matches!(
                    effect,
                    "unverifiable" | "unchanged" | "partial" | "suspected_noop"
                )
            })
        {
            result["guidance"] = json!(crate::language::uncertain(language));
        }
        Ok(result)
    }
    pub async fn discard_audio(&mut self) -> Result<(), ToolError> {
        #[cfg(target_os = "windows")]
        if let Some((_, crate::driver::AudioCompletion::Worker(capture))) = self.audio.as_ref() {
            // This epoch may outlive a replacement input binding. Its exact
            // original output observation, not "current", selects cleanup.
            capture.discard().await?;
        }
        #[cfg(not(target_os = "windows"))]
        if self.id.is_some() {
            let cleanup = self.native.lock().await.discard_audio(self.epoch);
            cleanup.await?;
        }
        self.audio = None;
        Ok(())
    }

    pub fn wait_audio_finished(
        &self,
    ) -> futures_util::future::BoxFuture<'static, Result<(), ToolError>> {
        let completion = self
            .audio
            .as_ref()
            .map(|(_, completion)| completion.clone());
        Box::pin(async move {
            completion
                .ok_or_else(|| failed("Computer audio recording is not active"))?
                .wait()
                .await
                .map_err(|error| ToolError::CleanupUnconfirmed(error.to_string()))
        })
    }

    pub async fn finish_turn(
        &mut self,
        session: &str,
        turn: &str,
        execution: &crate::ExecutionCorrelation,
        language: Language,
    ) -> Result<(), ToolError> {
        if self.id.as_deref().is_some_and(|id| id != session) {
            return Err(failed("Computer Use Session identity mismatch"));
        }
        if !matches!(self.state, EpochState::Open) || self.id.is_none() {
            return Ok(());
        }
        #[cfg(target_os = "windows")]
        let native = {
            let close = self
                .native
                .lock()
                .await
                .finish_windows_turn(self.epoch, session, turn, execution);
            close.await
        };
        #[cfg(all(target_os = "linux", not(target_env = "musl")))]
        let raw =
            Driver::finish_raw_native_turn(&self.native, self.epoch, session, turn, execution)
                .await;
        let cursor = self.owner.cursor();
        let browsers = self
            .browsers
            .finish_turn(turn, execution, &cursor, language)
            .await;
        #[cfg(target_os = "windows")]
        {
            match (native, browsers) {
                (Ok(()), Ok(())) => Ok(()),
                (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
                (Err(native), Err(browsers)) => Err(ToolError::CleanupUnconfirmed(format!(
                    "{native}; browser turn cleanup: {browsers}"
                ))),
            }
        }
        #[cfg(all(target_os = "linux", not(target_env = "musl")))]
        {
            match (raw, browsers) {
                (Ok(()), Ok(())) => {
                    self.raw_computer.handles.retain(|_, owner| {
                        !(owner.0 == session && owner.1 == turn && &owner.2 == execution)
                    });
                    Ok(())
                }
                (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
                (Err(raw), Err(browser)) => Err(ToolError::CleanupUnconfirmed(format!(
                    "{raw}; browser turn cleanup: {browser}"
                ))),
            }
        }
        #[cfg(not(any(
            target_os = "windows",
            all(target_os = "linux", not(target_env = "musl"))
        )))]
        {
            browsers
        }
    }
    async fn windows(
        &mut self,
        pid: Option<u32>,
        cancellation: &CancellationToken,
        language: Language,
        #[cfg(target_os = "windows")] invocation: &crate::InvocationContext<'_>,
    ) -> Result<Vec<WindowInfo>, ToolError> {
        let output: ListWindowsOutput = decode(
            self.invoke_native(
                "list_windows",
                pid.map_or_else(|| json!({}), |pid| json!({"pid": pid})),
                cancellation,
                language,
                #[cfg(target_os = "windows")]
                invocation,
            )
            .await?,
        )?;
        Ok(output.windows)
    }
    async fn apps(
        &mut self,
        _session: &str,
        cancellation: &CancellationToken,
        language: Language,
        #[cfg(target_os = "windows")] invocation: &crate::InvocationContext<'_>,
    ) -> Result<Value, ToolError> {
        let apps: ListAppsOutput = decode(
            self.invoke_native(
                "list_apps",
                json!({}),
                cancellation,
                language,
                #[cfg(target_os = "windows")]
                invocation,
            )
            .await?,
        )?;
        let windows = self
            .windows(
                None,
                cancellation,
                language,
                #[cfg(target_os = "windows")]
                invocation,
            )
            .await?;
        let mut by_pid = HashMap::<u32, Vec<Value>>::new();
        for (pid, row) in window_rows(windows, language).await? {
            if let Some(pid) = pid {
                by_pid.entry(pid).or_default().push(row);
            }
        }
        Ok(json!(apps.apps.into_iter().map(|app| json!({
            "id":app_id(&app), "displayName":app.name,
            "isRunning":app.running, "windows":by_pid.get(&app.pid).map_or(&[][..], Vec::as_slice)
        })).collect::<Vec<_>>()))
    }
    async fn retire_target(&mut self, handle: &str) -> Result<(), ToolError> {
        if let Some(target) = self.targets.get(handle) {
            self.owner.preview().remove(
                self.epoch,
                &preview::window_key(&target.window, &target.process),
            );
        }
        #[cfg(target_os = "macos")]
        {
            self.raw_computer.retiring_mac_window(handle);
            let result = async {
                if let Some(target) = self.targets.get_mut(handle) {
                    target.invalidate_observation();
                    if let Some(window) = target.macos.as_ref() {
                        window.release().await.map_err(|error| {
                            ToolError::CleanupUnconfirmed(format!(
                                "native accessibility window release was not confirmed: {error}"
                            ))
                        })?;
                    }
                }
                Ok(())
            }
            .await;
            self.raw_computer.retired_mac_window(handle, &result);
            result?;
        }
        self.targets.remove(handle);
        Ok(())
    }

    async fn retire_failed_target(&mut self, handle: &str, error: ToolError) -> ToolError {
        match self.retire_target(handle).await {
            Ok(()) => error,
            Err(cleanup) => ToolError::CleanupUnconfirmed(format!("{error}; {cleanup}")),
        }
    }

    async fn verify(
        &mut self,
        handle: &str,
        _session: &str,
        cancellation: &CancellationToken,
        language: Language,
        #[cfg(target_os = "windows")] invocation: &crate::InvocationContext<'_>,
    ) -> Result<WindowInfo, ToolError> {
        let target = self.targets.get(handle).ok_or_else(|| {
            failed(crate::language::i18n_catalog::desktop::stale_target_rebind(
                language,
            ))
        })?;
        #[cfg(target_os = "macos")]
        crate::macos::require_desktop().await?;
        let pid = target
            .window
            .pid
            .ok_or_else(|| failed("window has no process"))?;
        if crate::identity::process(pid).ok().as_ref() != Some(&target.process) {
            let error = failed(
                crate::language::i18n_catalog::desktop::stale_target_process_changed(language),
            );
            #[cfg(target_os = "macos")]
            Driver::retire_mac_generation(
                &self.native,
                i32::try_from(pid).map_err(failed)?,
                &target.process,
            )
            .await
            .map_err(|cleanup| ToolError::CleanupUnconfirmed(format!("{error}; {cleanup}")))?;
            return Err(self.retire_failed_target(handle, error).await);
        }
        let id = target.window.window_id;
        #[cfg(target_os = "macos")]
        let macos = target.macos.clone();
        let windows = self
            .windows(
                Some(pid),
                cancellation,
                language,
                #[cfg(target_os = "windows")]
                invocation,
            )
            .await?;
        let Some(window) = windows
            .into_iter()
            .find(|w| w.pid == Some(pid) && w.window_id == id)
        else {
            let error = failed(
                crate::language::i18n_catalog::desktop::stale_target_window_closed(language),
            );
            return Err(self.retire_failed_target(handle, error).await);
        };
        #[cfg(target_os = "macos")]
        let window = if let Some(macos) = macos {
            let verified = macos.verify().await;
            match verified {
                Ok(bounds) => WindowInfo { bounds, ..window },
                Err(error) => {
                    let stale = match &error {
                        ToolError::Failed(message) => message.starts_with("stale_target:"),
                        ToolError::Native(error) => {
                            error.code == platform_macos::ax::bindings::kAXErrorInvalidUIElement
                        }
                        _ => false,
                    };
                    if stale {
                        return Err(self.retire_failed_target(handle, error).await);
                    }
                    // AX timeouts do not prove that the window was replaced.
                    // Keep its retained identity, but require a fresh observation
                    // before any indexed or coordinate input can resume.
                    self.targets
                        .get_mut(handle)
                        .unwrap()
                        .invalidate_observation();
                    macos.clear().await.map_err(|cleanup| {
                        ToolError::CleanupUnconfirmed(format!("{error}; {cleanup}"))
                    })?;
                    return Err(error);
                }
            }
        } else {
            window
        };
        Ok(window)
    }
    #[cfg(target_os = "macos")]
    async fn prepare_page_frame(
        &mut self,
        handle: &str,
        window: &WindowInfo,
        cancellation: &CancellationToken,
    ) -> Result<platform_macos::capture::FrozenWindowCapture, ToolError> {
        use crate::macos::page_scroll::PageFrame;

        if cancellation.is_cancelled() {
            return Err(failed("Computer Use cancelled before native geometry read"));
        }
        let pid = window
            .pid
            .ok_or_else(|| failed("window process identity unavailable"))?;
        let process = self.targets.get(handle).unwrap().process.clone();
        let pending = {
            self.native.lock().await.cursors.window_geometry(
                i32::try_from(pid).map_err(failed)?,
                u32::try_from(window.window_id).map_err(failed)?,
            )
        };
        let geometry = pending.await?;
        if crate::identity::process(pid).ok().as_ref() != Some(&process) {
            let error =
                failed("stale_target: application process changed during native geometry read");
            Driver::retire_mac_generation(
                &self.native,
                i32::try_from(pid).map_err(failed)?,
                &process,
            )
            .await
            .map_err(|cleanup| ToolError::CleanupUnconfirmed(format!("{error}; {cleanup}")))?;
            return Err(self.retire_failed_target(handle, error).await);
        }
        let frame = PageFrame::from_native_geometry(geometry.clone())?;
        let requested_size = frame.requested_image_size();
        // Geometry belongs to this retained target, independently of AX binding
        // or image success. Observation invalidation does not roll it back.
        self.targets.get_mut(handle).unwrap().page_frame = Some(frame);
        platform_macos::capture::FrozenWindowCapture::source_defaults(geometry, requested_size)
            .map_err(failed)
    }
    async fn observe(
        &mut self,
        handle: &str,
        (kind, diff): (ObservationKind, bool),
        session: &str,
        cancellation: &CancellationToken,
        language: Language,
        #[cfg(target_os = "windows")] invocation: &crate::InvocationContext<'_>,
    ) -> Result<Value, ToolError> {
        self.verify(
            handle,
            session,
            cancellation,
            language,
            #[cfg(target_os = "windows")]
            invocation,
        )
        .await?;
        let ax = !matches!(kind, ObservationKind::Screenshot);
        let screenshot = !matches!(kind, ObservationKind::Ax);
        let capture_image = screenshot;
        #[cfg(target_os = "macos")]
        if screenshot {
            tokio::task::spawn_blocking(|| {
                crate::macos::tcc::require(crate::macos::tcc::Grant::ScreenRecording)
            })
            .await
            .map_err(failed)??;
        }
        // Clear old authority before attempting observation; failure cannot leave
        // a misleading older capture active under a newer model observation.
        // Pure screenshot observations keep retained AX elements valid so callers
        // can interleave getAXState() -> getScreenshot() -> click(index).
        let target = self.targets.get_mut(handle).unwrap();
        let previous_snapshot = target.snapshot.take();
        target.capture = None;
        #[cfg(target_os = "macos")]
        let own_ax = target.macos.is_some();
        #[cfg(not(target_os = "macos"))]
        let own_ax = false;
        #[cfg(target_os = "macos")]
        if ax && let Some(macos) = target.macos.clone() {
            macos.clear().await?;
        }
        crate::observation::settle(crate::observation::NATIVE_SETTLE, cancellation).await?;
        // The application may move or close during the settling window.
        let window = self
            .verify(
                handle,
                session,
                cancellation,
                language,
                #[cfg(target_os = "windows")]
                invocation,
            )
            .await?;
        #[cfg(target_os = "macos")]
        let prepared_capture = self
            .prepare_page_frame(handle, &window, cancellation)
            .await?;
        #[cfg(target_os = "macos")]
        let frozen_result = if capture_image && window.is_on_screen {
            Some(
                Driver::capture_prepared_window(
                    &self.native,
                    prepared_capture,
                    ax && !own_ax,
                    self.epoch,
                    cancellation,
                    language,
                )
                .await?,
            )
        } else {
            let _ = prepared_capture;
            // AX-only observations skip ScreenCaptureKit; off-screen captures use
            // a separate WindowServer SPI via the native tool path.
            None
        };
        #[cfg(not(target_os = "macos"))]
        let frozen_result: Option<CallResult> = None;
        #[cfg(all(target_os = "linux", not(target_env = "musl")))]
        let linux_observation = if ax && Driver::linux_x11_selected() {
            Some(
                Driver::observe_native_window(
                    &self.native,
                    platform_linux::atspi::native_observation::NativeObservationRequest {
                        pid: window.pid.ok_or_else(|| failed("window has no process"))?,
                        window_id: window.window_id,
                        deadline: None,
                    },
                    cua_driver_sdk::NativeObservationOptions {
                        include_screenshot: capture_image,
                        max_image_dimension: Some(0),
                    },
                    self.epoch,
                    cancellation,
                    language,
                )
                .await?,
            )
        } else {
            None
        };
        #[cfg(not(all(target_os = "linux", not(target_env = "musl"))))]
        let linux_observation: Option<CallResult> = None;
        let native_linux_ax = linux_observation.is_some();
        #[cfg(target_os = "windows")]
        let mut windows_source = None;
        let result = if let Some(result) = frozen_result {
            result
        } else if let Some(result) = linux_observation {
            result
        } else if !own_ax || capture_image {
            let max_image_dimension = if cfg!(target_os = "linux") { 0 } else { 1600 };
            let mut arguments = json!({"pid":window.pid,"window_id":window.window_id,"include_accessibility_tree":ax && !own_ax,"include_screenshot":capture_image,"tree_format":"both","max_elements":1000,"max_image_dimension":max_image_dimension});
            if cfg!(target_os = "linux") {
                arguments.as_object_mut().unwrap().remove("max_elements");
                arguments["full_output"] = json!(true);
            }
            #[cfg(target_os = "windows")]
            {
                let call = self
                    .raw_windows_tool(
                        RawTool::GetWindowState,
                        arguments,
                        false,
                        cancellation,
                        language,
                        invocation,
                    )
                    .await?;
                windows_source = call.source;
                call.value
            }
            #[cfg(not(target_os = "windows"))]
            self.invoke_native(
                "get_window_state",
                arguments,
                cancellation,
                language,
                #[cfg(target_os = "windows")]
                invocation,
            )
            .await?
        } else {
            CallResult {
                content: vec![],
                structured_content: Some(json!({"pid":window.pid,"window_id":window.window_id})),
            }
        };
        #[cfg(all(target_os = "linux", not(target_env = "musl")))]
        let mut result = result;
        let capture = result
            .structured_content
            .as_ref()
            .and_then(|v| v["capture_id"].as_str())
            .map(str::to_owned);
        let image = result
            .content
            .iter()
            .find(|block| matches!(block, ContentBlock::Image { .. }))
            .cloned();
        let capture = image.as_ref().and(capture);
        #[cfg(all(target_os = "linux", not(target_env = "musl")))]
        let native_ax = if native_linux_ax {
            let raw = result
                .structured_content
                .as_mut()
                .and_then(Value::as_object_mut)
                .and_then(|output| output.remove("native_ax"))
                .ok_or_else(|| failed("native accessibility rows unavailable"))?;
            let raw: platform_linux::atspi::native_ax::NativeAxSnapshot =
                serde_json::from_value(raw).map_err(failed)?;
            crate::linux_ax::validate_snapshot(&raw).map_err(failed)?;
            Some(raw)
        } else {
            None
        };
        #[cfg(all(target_os = "linux", not(target_env = "musl")))]
        let native_ax_diagnostics = native_linux_ax.then(|| {
            let native = result.structured_content.as_ref();
            json!({
                "elements_complete":native.and_then(|value| value.get("elements_complete")),
                "truncated":native.and_then(|value| value.get("truncated")),
                "truncation_reason":native.and_then(|value| value.get("truncation_reason")),
                "degraded":native.and_then(|value| value.get("degraded")),
                "degraded_reason":native.and_then(|value| value.get("degraded_reason")),
                "native_profile":native.and_then(|value| value.get("native_observation")),
            })
        });
        let mut snapshot: WindowStateOutput = decode(result)?;
        if snapshot.pid != window.pid.unwrap() || snapshot.window_id != window.window_id {
            return Err(failed("observation target changed"));
        }
        if (matches!(kind, ObservationKind::Screenshot)
            || (cfg!(target_os = "macos") && screenshot))
            && image.is_none()
        {
            return Err(failed("screenshot_unavailable: provider returned no image"));
        }
        #[cfg(target_os = "macos")]
        if image.is_some() {
            self.verify(handle, session, cancellation, language).await?;
        }
        if image.is_some()
            && !cfg!(target_os = "macos")
            && self
                .verify(
                    handle,
                    session,
                    cancellation,
                    language,
                    #[cfg(target_os = "windows")]
                    invocation,
                )
                .await?
                .bounds
                != window.bounds
        {
            return Err(failed(
                crate::language::i18n_catalog::desktop::window_geometry_changed(language),
            ));
        }
        if !ax
            && !native_linux_ax
            && !cfg!(target_os = "macos")
            && let Some(previous) = previous_snapshot
            && snapshot.snapshot_id.is_some()
            && snapshot.snapshot_id == previous.snapshot_id
        {
            // The SDK refreshed this exact snapshot's image in place. Keep
            // only its retained rows; a different snapshot cannot reuse them.
            snapshot.elements = previous.elements;
        }
        #[cfg(target_os = "linux")]
        let image = if screenshot {
            match image {
                Some(ContentBlock::Image { data, .. }) => Some(ContentBlock::Image {
                    data: crate::linux_image::jpeg(data).await?,
                    mime_type: "image/jpeg".into(),
                }),
                other => other,
            }
        } else {
            image
        };
        let target = self.targets.get_mut(handle).unwrap();
        let mut output = serde_json::Map::new();
        #[cfg(all(target_os = "linux", not(target_env = "musl")))]
        let native_full = if let Some(raw) = native_ax.as_ref() {
            let public = self.linux_ids.assign(
                window.window_id,
                raw,
                crate::linux_ax::ReadCoverage::for_query(None),
            );
            let mut metadata = public.metadata().map_err(failed)?;
            metadata["observation"] = native_ax_diagnostics.unwrap_or(Value::Null);
            output.insert("nativeAX".into(), metadata);
            ax.then(|| public.render())
        } else {
            None
        };
        if ax {
            let full = snapshot.tree_markdown.clone().unwrap_or_default();
            #[cfg(all(target_os = "linux", not(target_env = "musl")))]
            let full = native_full.unwrap_or(full);
            #[cfg(target_os = "macos")]
            let full = if let Some(macos) = target.macos.clone() {
                macos.observe().await?
            } else {
                full
            };
            // Retain raw observation rows, never localized framing, as the
            // diff basis across evaluations with different captured languages.
            let body = if diff && cfg!(target_os = "macos") {
                display_diff(target.previous.as_deref(), &full, language)
            } else {
                full.clone()
            };
            let mut state = if native_linux_ax {
                body
            } else {
                let app = format!("{:?}", window.app_name);
                let title = format!("{:?}", window.title);
                let header =
                    crate::language::i18n_catalog::desktop::window_header(language, &app, &title);
                format!("{header}\n{body}")
            };
            if !native_linux_ax
                && (snapshot.truncated == Some(true) || snapshot.degraded == Some(true))
            {
                let fallback =
                    crate::language::i18n_catalog::desktop::partial_accessibility_tree(language);
                let reason = snapshot
                    .truncation_reason
                    .as_deref()
                    .or(snapshot.degraded_reason.as_deref())
                    .unwrap_or(fallback);
                state.push('\n');
                state.push_str(
                    &crate::language::i18n_catalog::desktop::observation_incomplete(
                        language, reason,
                    ),
                );
            }
            target.previous = Some(full);
            output.insert("state".into(), json!(state));
        }
        if screenshot && let Some(image) = image {
            output.insert("image".into(), json!(image));
            if let (Some(width), Some(height)) =
                (snapshot.screenshot_width, snapshot.screenshot_height)
            {
                output.insert(
                    "imageDimensions".into(),
                    json!({"width": width, "height": height}),
                );
            }
        }
        #[cfg(target_os = "macos")]
        {
            snapshot.screenshot_frame_valid = Some(screenshot);
        }
        target.window = window;
        target.snapshot = Some(snapshot);
        target.capture = capture;
        #[cfg(target_os = "windows")]
        {
            target.windows_source = windows_source;
        }
        Ok(Value::Object(output))
    }
    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    async fn linux_click(
        &mut self,
        handle: &str,
        input: Value,
        session: &str,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<Value, ToolError> {
        use crate::linux_input::ClickTarget;
        use platform_linux::input::native_window::{
            NativeClickButton, NativeWindowInput, NativeWindowInputRequest,
        };

        let alias = self
            .linux_alias_window(handle, &input, session, cancellation, language)
            .await?;
        let click = crate::linux_input::Click::parse(input).map_err(failed)?;
        let (window, native_id) = match alias {
            Some((window, native_id)) => (window, Some(native_id)),
            None => (
                self.verify(handle, session, cancellation, language).await?,
                None,
            ),
        };
        let point = match click.target {
            ClickTarget::Coordinates(point) => point,
            ClickTarget::Element(id) => {
                let request = platform_linux::input::native_element::NativeElementClickRequest {
                    pid: window.pid.ok_or_else(|| failed("window has no process"))?,
                    window_id: u32::try_from(window.window_id).map_err(failed)?,
                    element_id: native_id.or(id),
                    button: match click.button {
                        MouseButton::Left => NativeClickButton::Left,
                        MouseButton::Right => NativeClickButton::Right,
                        MouseButton::Middle => NativeClickButton::Middle,
                    },
                    count: click.count,
                    deadline: None,
                };
                Driver::click_native_element_window(
                    &self.native,
                    request,
                    self.epoch,
                    cancellation,
                    language,
                )
                .await?;
                return Ok(Value::Null);
            }
        };
        let cue = if click.count == 0 {
            cursor_overlay::CursorAction::Idle
        } else {
            cursor_overlay::CursorAction::Click
        };
        self.linux_cue(&window, point, cue, cancellation).await?;
        let request = NativeWindowInputRequest {
            pid: window.pid.ok_or_else(|| failed("window has no process"))?,
            window_id: u32::try_from(window.window_id).map_err(failed)?,
            input: NativeWindowInput::Click {
                point: point.coordinates(),
                button: match click.button {
                    MouseButton::Left => NativeClickButton::Left,
                    MouseButton::Right => NativeClickButton::Right,
                    MouseButton::Middle => NativeClickButton::Middle,
                },
                count: click.count,
            },
        };
        // The SDK checks live bounds after native target setup, even for zero clicks.
        Driver::input_native_window(&self.native, request, self.epoch, cancellation, language)
            .await?;
        Ok(Value::Null)
    }

    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    async fn linux_alias_window(
        &mut self,
        handle: &str,
        input: &Value,
        session: &str,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<Option<(WindowInfo, String)>, ToolError> {
        let Some(id) = input
            .get("element_id")
            .and_then(Value::as_str)
            .filter(|id| crate::linux_input::public_element_id(id))
        else {
            return Ok(None);
        };
        let window = self.verify(handle, session, cancellation, language).await?;
        let native_id = self
            .linux_ids
            .resolve(window.window_id, Some(id))
            .map_err(failed)?
            .expect("a present public selector resolves to a present native selector")
            .to_owned();
        Ok(Some((window, native_id)))
    }

    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    async fn linux_cue(
        &self,
        window: &WindowInfo,
        point: crate::linux_input::Point,
        cue: cursor_overlay::CursorAction,
        cancellation: &CancellationToken,
    ) -> Result<(), ToolError> {
        if point.check_window(&window.bounds).is_err() {
            return Ok(());
        }
        let point = point.coordinates();
        let cursor = self.owner.cursor();
        if cursor.enabled && self.native.lock().await.cursors.registered() {
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err(failed("Computer Use cancelled before input dispatch")),
                result = async {
                    let mut native = self.native.lock().await;
                    native.cursors.update(
                        &cursor,
                        Some([
                            window.bounds.x + f64::from(point[0]),
                            window.bounds.y + f64::from(point[1]),
                        ]),
                        cue,
                        Some(window.window_id),
                    ).await
                } => { result?; }
            }
        }
        Ok(())
    }

    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    async fn linux_scroll(
        &mut self,
        handle: &str,
        input: Value,
        session: &str,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<Value, ToolError> {
        use platform_linux::input::native_window::{
            NativeScrollDirection, NativeWindowInput, NativeWindowInputRequest,
        };
        let alias = self
            .linux_alias_window(handle, &input, session, cancellation, language)
            .await?;
        let scroll = crate::linux_input::Scroll::parse(input).map_err(failed)?;
        let (window, native_id) = match alias {
            Some((window, native_id)) => (window, Some(native_id)),
            None => (
                self.verify(handle, session, cancellation, language).await?,
                None,
            ),
        };
        if let Some(id) = scroll.element_id {
            let request = platform_linux::input::native_element::NativeElementScrollRequest {
                pid: window.pid.ok_or_else(|| failed("window has no process"))?,
                window_id: u32::try_from(window.window_id).map_err(failed)?,
                element_id: native_id.unwrap_or(id),
                direction: match scroll.direction {
                    Direction::Up => NativeScrollDirection::Up,
                    Direction::Down => NativeScrollDirection::Down,
                    Direction::Left => NativeScrollDirection::Left,
                    Direction::Right => NativeScrollDirection::Right,
                },
                pixels: scroll.pixels,
                deadline: None,
            };
            Driver::scroll_native_element_window(
                &self.native,
                request,
                self.epoch,
                cancellation,
                language,
            )
            .await?;
            return Ok(Value::Null);
        }
        if let (Some(x), Some(y)) = (scroll.x, scroll.y) {
            self.linux_cue(
                &window,
                crate::linux_input::Point::from_coordinates([x, y]),
                cursor_overlay::CursorAction::Scroll,
                cancellation,
            )
            .await?;
        }
        let request = NativeWindowInputRequest {
            pid: window.pid.ok_or_else(|| failed("window has no process"))?,
            window_id: u32::try_from(window.window_id).map_err(failed)?,
            input: NativeWindowInput::Scroll {
                x: scroll.x,
                y: scroll.y,
                pixels: scroll.pixels,
                direction: match scroll.direction {
                    Direction::Up => NativeScrollDirection::Up,
                    Direction::Down => NativeScrollDirection::Down,
                    Direction::Left => NativeScrollDirection::Left,
                    Direction::Right => NativeScrollDirection::Right,
                },
            },
        };
        Driver::input_native_window(&self.native, request, self.epoch, cancellation, language)
            .await?;
        Ok(Value::Null)
    }

    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    async fn linux_drag(
        &mut self,
        handle: &str,
        input: Value,
        session: &str,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<Value, ToolError> {
        let drag = crate::linux_input::Drag::parse(input).map_err(failed)?;
        let [from, to] = drag.path.as_slice() else {
            return Err(failed("Linux app drag requires two projected points"));
        };
        let window = self.verify(handle, session, cancellation, language).await?;
        from.check_window(&window.bounds).map_err(failed)?;
        to.check_window(&window.bounds).map_err(failed)?;
        self.linux_cue(
            &window,
            *from,
            cursor_overlay::CursorAction::Drag,
            cancellation,
        )
        .await?;
        let [from_x, from_y] = from.coordinates();
        let [to_x, to_y] = to.coordinates();
        let args = json!({
            "target":{"kind":"window","pid":window.pid,"window_id":window.window_id},
            "from_x":from_x,"from_y":from_y,"to_x":to_x,"to_y":to_y,"delivery_mode":"background",
        });
        self.invoke_native_window_pixels("drag", args, cancellation, language)
            .await
            .map(|result| result.structured_content.unwrap_or(Value::Null))
    }

    async fn action(
        &mut self,
        handle: &str,
        action: Action,
        session: &str,
        cancellation: &CancellationToken,
        language: Language,
        invocation: &crate::InvocationContext<'_>,
    ) -> Result<Value, ToolError> {
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let _ = invocation;
        let action = match action {
            Action::LinuxClick { input } => {
                #[cfg(all(target_os = "linux", not(target_env = "musl")))]
                {
                    if Driver::linux_x11_selected() {
                        return self
                            .linux_click(handle, input, session, cancellation, language)
                            .await;
                    }
                    linux_generic_pointer_action(LinuxPointerTool::Click, input)?
                }
                #[cfg(not(all(target_os = "linux", not(target_env = "musl"))))]
                {
                    let _ = input;
                    return Err(failed(
                        "Linux native coordinate clicks require a GNU/Linux runtime",
                    ));
                }
            }
            Action::LinuxScroll { input } => {
                #[cfg(all(target_os = "linux", not(target_env = "musl")))]
                {
                    if Driver::linux_x11_selected() {
                        return self
                            .linux_scroll(handle, input, session, cancellation, language)
                            .await;
                    }
                    linux_generic_pointer_action(LinuxPointerTool::Scroll, input)?
                }
                #[cfg(not(all(target_os = "linux", not(target_env = "musl"))))]
                {
                    let _ = input;
                    return Err(failed(
                        "Linux native scrolling requires a GNU/Linux runtime",
                    ));
                }
            }
            Action::LinuxDrag { input } => {
                #[cfg(all(target_os = "linux", not(target_env = "musl")))]
                {
                    return self
                        .linux_drag(handle, input, session, cancellation, language)
                        .await;
                }
                #[cfg(not(all(target_os = "linux", not(target_env = "musl"))))]
                {
                    let _ = input;
                    return Err(failed("Linux native dragging requires a GNU/Linux runtime"));
                }
            }
            action => action,
        };
        let cursor = self.owner.cursor();
        validate_native_action(crate::desktop::local_platform(), &action)?;
        let window = self
            .verify(
                handle,
                session,
                cancellation,
                language,
                #[cfg(target_os = "windows")]
                invocation,
            )
            .await?;
        if matches!(action, Action::BringToFront) {
            let pid = window.pid.ok_or_else(|| failed("window has no process"))?;
            let window_id = window.window_id;
            let args = json!({ "pid": pid, "window_id": window_id });
            #[cfg(target_os = "windows")]
            let result = self
                .raw_windows_tool(
                    RawTool::ActivateWindow,
                    args,
                    false,
                    cancellation,
                    language,
                    invocation,
                )
                .await
                .map(|call| call.value);
            #[cfg(not(target_os = "windows"))]
            let result = self
                .invoke_native("bring_to_front", args, cancellation, language)
                .await;
            let receipt = result?.structured_content.ok_or_else(|| {
                ToolError::OutcomeUnknown("Window activation returned no receipt".into())
            })?;
            #[cfg(target_os = "macos")]
            let confirmed = receipt["pid"].as_u64() == Some(u64::from(pid))
                && receipt["window_id"].as_u64() == Some(window_id)
                && receipt["status"] == "activated"
                && receipt["activated"] == true
                && receipt["exact_window_effect"]["verified"] == true;
            #[cfg(target_os = "windows")]
            let confirmed = {
                let hwnd = format!("0x{window_id:x}");
                receipt["landed_on_target"] == true
                    && receipt["target_hwnd"].as_str() == Some(hwnd.as_str())
                    && receipt["now_fg_hwnd"].as_str() == Some(hwnd.as_str())
            };
            #[cfg(target_os = "linux")]
            let confirmed = receipt["pid"].as_u64() == Some(u64::from(pid))
                && receipt["window_id"].as_u64() == Some(window_id)
                && receipt["verified"] == true;
            #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
            let confirmed = false;
            if !confirmed {
                return Err(ToolError::OutcomeUnknown(format!(
                    "Foreground activation of window {window_id} (pid {pid}) was not confirmed: {receipt}"
                )));
            }
            return Ok(receipt);
        }
        #[cfg(target_os = "macos")]
        {
            use crate::macos::page_scroll::dispatch::{Operation, PointerAction};
            let pointer = match &action {
                Action::Scroll {
                    target: position,
                    direction,
                    distance,
                } => {
                    let pages = match distance {
                        None => 1.0,
                        Some(Distance::Pages(pages)) => *pages,
                        Some(Distance::Pixels { .. }) => unreachable!(),
                    };
                    let direction = match direction {
                        Direction::Up => Direction::Up,
                        Direction::Down => Direction::Down,
                        Direction::Left => Direction::Left,
                        Direction::Right => Direction::Right,
                    };
                    Some((position.clone(), Operation::Pages { direction, pages }))
                }
                Action::MoveCursor { target } => Some((target.clone(), Operation::Move)),
                _ => None,
            };
            if let Some((position, operation)) = pointer {
                let target = self.targets.get(handle).unwrap();
                let request = PointerAction {
                    pid: i32::try_from(
                        window
                            .pid
                            .ok_or_else(|| failed("native application process unavailable"))?,
                    )
                    .map_err(failed)?,
                    generation: target.process.clone(),
                    frame: target.page_frame.clone().ok_or_else(|| {
                        failed("native pointer input requires retained app-state geometry")
                    })?,
                    accessibility: target
                        .macos
                        .clone()
                        .map(crate::macos::page_scroll::dispatch::AccessibilityTarget::Window),
                    position,
                    operation,
                };
                let result = request
                    .run(&self.native, self.epoch, &cursor, cancellation, language)
                    .await;
                return result.map(|result| result.structured_content.unwrap_or(Value::Null));
            }
        }
        #[cfg(target_os = "macos")]
        if let Action::Click {
            target: Position::Element(index),
            options,
        } = &action
            && let Some(macos) = self.targets.get(handle).unwrap().macos.clone()
        {
            if options.delivery_mode == DeliveryMode::Foreground {
                return Err(failed(
                    r#"unsupported: foreground click on macOS requires [x, y] coordinates (call app.bringToFront() before app.click(index), or use app.click([x, y], { deliveryMode: "foreground" }))"#,
                ));
            }
            let count = options.click_count.unwrap_or(1);
            if !(1..=3).contains(&count) {
                return Err(failed("clickCount must be between 1 and 3"));
            }
            let index = i64::try_from(*index).map_err(|_| failed("element index out of range"))?;
            let button = options.mouse_button.unwrap_or(MouseButton::Left);
            let always_simulate =
                crate::macos::page_scroll::element_click::configured_simulation()?;
            let authority = invocation
                .native_monitor_authority()
                .ok_or_else(|| failed("native input requires its current Host monitor lease"))?;
            let focus = macos.attach_focus(self.epoch, authority).await?;
            let result = macos
                .element_click(
                    crate::macos::page_scroll::element_click::ElementInput {
                        index,
                        count: i64::from(count),
                        button,
                        always_simulate,
                    },
                    cancellation.clone(),
                    focus,
                    self.owner.cursor(),
                    self.native.clone(),
                )
                .await;
            return result.map(|()| Value::Null);
        }
        let cursor_requested = matches!(action, Action::MoveCursor { .. });
        let point = if cursor_requested
            || (cursor.enabled && self.native.lock().await.cursors.registered())
        {
            self.cursor_point(
                handle,
                action.cursor_target(),
                &window,
                cancellation,
                language,
                #[cfg(target_os = "windows")]
                invocation,
            )
            .await
        } else {
            Err(failed("automatic native cursor disabled"))
        };
        if matches!(action, Action::MoveCursor { .. }) {
            let mut native = self.native.lock().await;
            let cursor = self.owner.cursor();
            return native
                .cursors
                .update(
                    &cursor,
                    Some(point?),
                    cursor_overlay::CursorAction::Idle,
                    Some(window.window_id),
                )
                .await
                .map(|state| json!(state));
        }
        if cursor.enabled
            && let Ok(point) = point
        {
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err(failed("Computer Use cancelled before input dispatch")),
                result = async {
                    let mut native = self.native.lock().await;
                    let cursor = self.owner.cursor();
                    native.cursors.update(
                        &cursor,
                        Some(point),
                        action.cursor_action(),
                        Some(window.window_id),
                    ).await
                } => { result?; }
            }
        }
        if cancellation.is_cancelled() {
            return Err(failed("Computer Use cancelled before input dispatch"));
        }
        #[cfg(target_os = "macos")]
        if matches!(
            &action,
            Action::Click {
                target: Position::Point(_),
                ..
            } | Action::Drag { .. }
        ) {
            let geometry = self.native.lock().await.cursors.window_geometry(
                i32::try_from(window.pid.ok_or_else(|| failed("window has no process"))?)
                    .map_err(failed)?,
                u32::try_from(window.window_id).map_err(failed)?,
            );
            let geometry = geometry.await?;
            if !self
                .targets
                .get(handle)
                .unwrap()
                .page_frame
                .as_ref()
                .is_some_and(|frame| frame.matches_geometry(&geometry))
            {
                self.targets.get_mut(handle).unwrap().invalidate_capture();
                return Err(failed(
                    "stale_capture: window geometry or display scale changed; getScreenshot again",
                ));
            }
        }
        let target = self.targets.get(handle).unwrap();
        #[cfg(target_os = "macos")]
        if crate::macos::Target::handles(&action)
            && let Some(macos) = target.macos.clone()
        {
            let result = macos.action(action, cancellation.clone()).await;
            return result.map(|()| Value::Null);
        }
        let bound = json!({"kind":"window","pid":window.pid,"window_id":window.window_id});
        #[cfg(target_os = "macos")]
        if let Action::Paste {
            index: None,
            text,
            options,
        } = action
        {
            let macos = target
                .macos
                .clone()
                .ok_or_else(|| failed("paste requires an exact native accessibility target"))?;
            let result = macos
                .paste(
                    text,
                    options.format.unwrap_or(PasteFormat::Text),
                    cancellation.clone(),
                )
                .await;
            let restored = result?;
            return Ok(if restored {
                Value::Null
            } else {
                json!({"warning": crate::language::i18n_catalog::desktop::clipboard_changed_during_paste(language)})
            });
        }
        let (name, args) = match action {
            Action::Click {
                target: position,
                options,
            } => {
                let count = options.click_count.unwrap_or(1);
                if !(1..=3).contains(&count) {
                    return Err(failed("clickCount must be between 1 and 3"));
                }
                let mut args = json!({"target":bound,"button":options.mouse_button.unwrap_or(MouseButton::Left).name(),"count":count,"delivery_mode":options.delivery_mode.as_str()});
                match position {
                    Position::Element(index) => {
                        args["element_token"] =
                            json!(target.element(index, language)?.element_token)
                    }
                    Position::Point(point) => {
                        target.point(point, &window, language)?;
                        #[cfg(target_os = "macos")]
                        let point = target.native_pixels(point)?;
                        args["x"] = json!(point[0]);
                        args["y"] = json!(point[1]);
                    }
                }
                ("click", args)
            }
            Action::SetValue { index, value } => (
                "set_value",
                json!({"pid":window.pid,"window_id":window.window_id,"element_token":target.element(index, language)?.element_token,"value":value}),
            ),
            Action::Secondary { index, action } if cfg!(target_os = "macos") => {
                let element = target.element(index, language)?;
                let (native, name) = match action.as_str() {
                    "AXShowMenu" | "Show Menu" => ("AXShowMenu", "show_menu"),
                    "AXPick" | "Pick" => ("AXPick", "pick"),
                    "AXConfirm" | "Confirm" => ("AXConfirm", "confirm"),
                    "AXCancel" | "Cancel" => ("AXCancel", "cancel"),
                    "AXOpen" | "Open" => ("AXOpen", "open"),
                    _ => {
                        return Err(failed(
                            "unsupported: Cua cannot deliver this accessibility action",
                        ));
                    }
                };
                if !element
                    .actions
                    .as_ref()
                    .is_some_and(|actions| actions.iter().any(|a| a == native))
                {
                    return Err(failed(
                        "action_not_exposed: select an action from the current accessibility observation",
                    ));
                }
                (
                    "click",
                    json!({"pid":window.pid,"window_id":window.window_id,"element_token":element.element_token,"action":name,"delivery_mode":"background"}),
                )
            }
            Action::TypeText {
                index: None,
                text,
                delivery_mode,
            } => (
                "type_text",
                json!({"target":bound,"text":text,"delivery_mode":delivery_mode.as_str()}),
            ),
            Action::Paste {
                index: None,
                text,
                options,
            } if matches!(options.format, None | Some(PasteFormat::Text)) => (
                "type_text",
                json!({"target":bound,"text":text,"delivery_mode":"background"}),
            ),
            Action::PressKey {
                index: None,
                key,
                delivery_mode,
            } => {
                let mut parts: Vec<_> = key.split('+').collect();
                let key = parts.pop().ok_or_else(|| failed("key must not be empty"))?;
                if key.is_empty() {
                    return Err(failed("key must not be empty"));
                }
                let modifiers: Result<Vec<_>, _> = parts
                    .into_iter()
                    .map(|part| match part.to_ascii_lowercase().as_str() {
                        "super" | "meta" | "cmd" | "command" => Ok(if cfg!(target_os = "macos") {
                            "cmd"
                        } else {
                            "super"
                        }),
                        "ctrl" | "control" => Ok("ctrl"),
                        "alt" | "option" => Ok("alt"),
                        "shift" => Ok("shift"),
                        _ => Err(failed("unsupported key modifier")),
                    })
                    .collect();
                (
                    "press_key",
                    json!({"target":bound,"key":key,"modifiers":modifiers?,"delivery_mode":delivery_mode.as_str()}),
                )
            }
            Action::Scroll {
                target: position,
                direction,
                distance,
            } => {
                let mut args = if cfg!(target_os = "windows") {
                    let Some(Distance::Pixels { pixels }) = distance else {
                        unreachable!()
                    };
                    json!({"direction":direction.name(),"pixels":pixels,"delivery_mode":"background"})
                } else if cfg!(target_os = "linux") {
                    let pixels = match distance {
                        None => 800.0,
                        Some(Distance::Pixels { pixels }) => pixels,
                        Some(Distance::Pages(_)) => unreachable!(),
                    };
                    let pixels = linux_scroll_pixels(pixels)?;
                    json!({"direction":direction.name(),"pixels":pixels,"delivery_mode":"background"})
                } else {
                    return Err(failed("unsupported native scroll platform"));
                };
                match position {
                    Position::Point(point) => {
                        let point = if cfg!(target_os = "windows") && args.get("pixels").is_some() {
                            windows_scroll_point(point)?
                        } else {
                            point
                        };
                        target.point(point, &window, language)?;
                        args["target"] = bound;
                        args["x"] = json!(point[0]);
                        args["y"] = json!(point[1]);
                    }
                    Position::Element(index)
                        if cfg!(any(target_os = "macos", target_os = "windows"))
                            || args.get("pixels").is_some() =>
                    {
                        args["pid"] = json!(window.pid);
                        args["window_id"] = json!(window.window_id);
                        args["element_token"] =
                            json!(target.element(index, language)?.element_token);
                        args["delivery_mode"] = json!("background");
                    }
                    _ => {
                        return Err(failed(
                            "unsupported: element scrolling is unavailable on this platform",
                        ));
                    }
                }
                ("scroll", args)
            }
            Action::Drag { from, to, options } => {
                target.point(from, &window, language)?;
                // Foreground drags (e.g. window resize or moving a window across
                // the screen) legitimately end outside the captured window rect.
                if options.delivery_mode == DeliveryMode::Foreground {
                    if !to.iter().all(|v| v.is_finite()) {
                        return Err(failed("drag destination coordinates must be finite"));
                    }
                } else {
                    target.point(to, &window, language)?;
                }
                #[cfg(target_os = "macos")]
                let (from, to) = (target.native_pixels(from)?, target.native_pixels(to)?);
                let mut args = json!({
                    "target": bound,
                    "from_x": from[0],
                    "from_y": from[1],
                    "to_x": to[0],
                    "to_y": to[1],
                    "delivery_mode": options.delivery_mode.as_str(),
                });
                if let Some(button) = options.button {
                    args["button"] = json!(match button {
                        MouseButton::Left => "left",
                        MouseButton::Right => "right",
                        MouseButton::Middle => "middle",
                    });
                }
                if !options.modifier.is_empty() {
                    let modifiers: Result<Vec<&str>, ToolError> = options
                        .modifier
                        .iter()
                        .map(|m| match m.trim().to_ascii_lowercase().as_str() {
                            "super" | "meta" | "cmd" | "command" => Ok("cmd"),
                            "ctrl" | "control" => Ok("ctrl"),
                            "alt" | "option" => Ok("option"),
                            "shift" => Ok("shift"),
                            _ => Err(failed("unsupported drag modifier")),
                        })
                        .collect();
                    args["modifier"] = json!(modifiers?);
                }
                if let Some(duration_ms) = options.duration_ms {
                    args["duration_ms"] = json!(duration_ms);
                }
                if let Some(steps) = options.steps {
                    args["steps"] = json!(steps);
                }
                ("drag", args)
            }
            _ => {
                return Err(failed(
                    "unsupported: this native operation is not implemented by the current adapter",
                ));
            }
        };
        let native_window_pixels = cfg!(any(target_os = "linux", target_os = "macos"))
            && (args.get("x").is_some() || name == "drag");
        #[cfg(target_os = "windows")]
        let result = {
            let tool = match name {
                "click" => RawTool::Click,
                "drag" => RawTool::Drag,
                "scroll" => RawTool::Scroll,
                "press_key" => RawTool::PressKey,
                "type_text" => RawTool::TypeText,
                "set_value" => RawTool::SetValue,
                _ => unreachable!("validated Windows App action"),
            };
            self.raw_windows_tool(
                tool,
                args,
                native_window_pixels,
                cancellation,
                language,
                invocation,
            )
            .await
            .map(|call| {
                self.targets.get_mut(handle).unwrap().windows_source = call.source;
                call.value
            })
        };
        #[cfg(not(target_os = "windows"))]
        let result = if native_window_pixels {
            self.invoke_native_window_pixels(
                name,
                args,
                cancellation,
                language,
                #[cfg(target_os = "windows")]
                invocation,
            )
            .await
        } else {
            self.invoke_native(
                name,
                args,
                cancellation,
                language,
                #[cfg(target_os = "windows")]
                invocation,
            )
            .await
        };
        // Linux/Windows keep their image frame until another observation.
        // Retained element tokens are revalidated by Cua on each action.
        result.map(|result| result.structured_content.unwrap_or(Value::Null))
    }
    pub async fn close_native(&mut self) -> Result<(), ToolError> {
        self.owner.preview().retire_epoch(self.epoch);
        match &self.state {
            EpochState::Closed => return Ok(()),
            EpochState::Open | EpochState::Closing => {}
        }
        self.state = EpochState::Closing;
        let mut failures = Vec::new();
        let handles: Vec<_> = self.targets.keys().cloned().collect();
        for handle in handles {
            if let Err(error) = self.retire_target(&handle).await {
                failures.push(error.to_string());
            }
        }
        let cursor = self.owner.cursor();
        if let Err(error) = self.browsers.retire_epoch(&cursor).await {
            failures.push(error.to_string());
        }
        let native_cleanup = if self.id.is_some() {
            let cleanup = self.native.lock().await.release_epoch(self.epoch);
            cleanup.await
        } else {
            Ok(())
        };
        if let Err(error) = native_cleanup {
            failures.push(error.to_string());
        }
        if !failures.is_empty() {
            return Err(ToolError::CleanupUnconfirmed(failures.join("; ")));
        }
        #[cfg(target_os = "macos")]
        self.raw_computer.clear_mac_targets();
        self.id = None;
        self.audio = None;
        #[cfg(all(target_os = "linux", not(target_env = "musl")))]
        {
            self.linux_ids = crate::linux_ax::ElementIds::default();
        }
        self.state = EpochState::Closed;
        Ok(())
    }

    async fn cursor_point(
        &self,
        handle: &str,
        position: Option<Position>,
        window: &WindowInfo,
        cancellation: &CancellationToken,
        language: Language,
        #[cfg(target_os = "windows")] invocation: &crate::InvocationContext<'_>,
    ) -> Result<[f64; 2], ToolError> {
        #[cfg(not(target_os = "windows"))]
        let _ = cancellation;
        let target = self
            .targets
            .get(handle)
            .ok_or_else(|| failed("stale_target"))?;
        match position {
            None => Ok([
                window.bounds.x + window.bounds.width / 2.0,
                window.bounds.y + window.bounds.height / 2.0,
            ]),
            Some(Position::Point(point)) => {
                target.point(point, window, language)?;
                #[cfg(target_os = "linux")]
                {
                    Ok([window.bounds.x + point[0], window.bounds.y + point[1]])
                }
                #[cfg(target_os = "macos")]
                {
                    target
                        .page_frame
                        .as_ref()
                        .ok_or_else(|| failed("cursor capture dimensions unavailable"))?
                        .screen_point(point)
                }
                #[cfg(target_os = "windows")]
                {
                    let snapshot = target.snapshot.as_ref().unwrap();
                    let width = f64::from(snapshot.screenshot_width.unwrap_or(0));
                    let height = f64::from(snapshot.screenshot_height.unwrap_or(0));
                    if width <= 0.0 || height <= 0.0 {
                        return Err(failed("cursor capture dimensions unavailable"));
                    }
                    Ok([
                        window.bounds.x + point[0] * window.bounds.width / width,
                        window.bounds.y + point[1] * window.bounds.height / height,
                    ])
                }
            }
            Some(Position::Element(index)) => {
                #[cfg(target_os = "macos")]
                if let Some(macos) = target.macos.clone() {
                    return macos.cursor_point(index).await;
                }
                #[cfg(target_os = "windows")]
                {
                    let element = target.element(index, language)?;
                    let result = self
                        .invoke_native(
                            "element_bounds",
                            json!({
                                "pid": window.pid,
                                "window_id": window.window_id,
                                "element_token": element.element_token,
                            }),
                            cancellation,
                            language,
                            #[cfg(target_os = "windows")]
                            invocation,
                        )
                        .await?;
                    let frame: cua_driver_contract::ElementFrame = serde_json::from_value(
                        result
                            .structured_content
                            .and_then(|mut value| value.get_mut("frame").map(Value::take))
                            .ok_or_else(|| failed("native element bounds unavailable"))?,
                    )
                    .map_err(failed)?;
                    Ok([frame.x + frame.w / 2.0, frame.y + frame.h / 2.0])
                }
                #[cfg(not(target_os = "windows"))]
                {
                    let _ = index;
                    Err(failed(
                        crate::language::i18n_catalog::desktop::cursor_geometry_unavailable(
                            language,
                        ),
                    ))
                }
            }
        }
    }
}
#[cfg(all(target_os = "linux", not(target_env = "musl")))]
#[derive(Clone, Copy)]
enum LinuxPointerTool {
    Click,
    Scroll,
}

#[cfg(all(target_os = "linux", not(target_env = "musl")))]
fn linux_generic_pointer_action(tool: LinuxPointerTool, input: Value) -> Result<Action, ToolError> {
    let target = if input.get("x").is_some() || input.get("y").is_some() {
        json!([input.get("x"), input.get("y")])
    } else {
        let id = input
            .get("element_id")
            .and_then(Value::as_str)
            .ok_or_else(|| failed(crate::linux_input::Error::ElementNotInWindow))?;
        let index = id
            .parse::<u64>()
            .ok()
            .filter(|index| index.to_string() == id)
            .ok_or_else(|| failed(crate::linux_input::Error::UnknownElementId(id.into())))?;
        json!(index)
    };
    let mut action = match tool {
        LinuxPointerTool::Click => json!({
            "kind":"click", "target":target,
            "options":{"mouseButton":input.get("mouse_button"),"clickCount":input.get("click_count")},
        }),
        LinuxPointerTool::Scroll => json!({
            "kind":"scroll", "target":target,"direction":input.get("direction").and_then(crate::linux_input::canonical_scroll_direction).map(Value::from).or_else(|| input.get("direction").cloned()),
        }),
    };
    if matches!(tool, LinuxPointerTool::Scroll)
        && let Some(pixels) = input.get("pixels")
    {
        action["distance"] = json!({"pixels":pixels});
    }
    serde_json::from_value(action).map_err(failed)
}

impl Target {
    fn invalidate_capture(&mut self) {
        self.capture = None;
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.screenshot_frame_valid = Some(false);
        }
    }

    #[cfg(target_os = "macos")]
    fn native_pixels(&self, point: [f64; 2]) -> Result<[f64; 2], ToolError> {
        self.page_frame
            .as_ref()
            .ok_or_else(|| failed("capture_required: read getScreenshot before coordinate input"))?
            .native_pixels(point)
    }

    fn invalidate_observation(&mut self) {
        self.snapshot = None;
        self.capture = None;
        self.previous = None;
    }
    fn element(
        &self,
        index: u64,
        language: Language,
    ) -> Result<&cua_driver_contract::WindowElement, ToolError> {
        self.snapshot
            .as_ref()
            .and_then(|s| s.elements.as_ref())
            .and_then(|elements| {
                elements
                    .iter()
                    .find(|e| e.element_index == index && e.element_token.is_some())
            })
            .ok_or_else(|| {
                failed(crate::language::i18n_catalog::desktop::stale_element_read_ax(language))
            })
    }
    fn point(
        &self,
        point: [f64; 2],
        window: &WindowInfo,
        language: Language,
    ) -> Result<(), ToolError> {
        #[cfg(target_os = "linux")]
        {
            let _ = language;
            crate::linux_input::Point::try_from(point)
                .and_then(|point| point.check_window(&window.bounds))
                .map_err(|error| failed(error.to_string()))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let snapshot = self.snapshot.as_ref().ok_or_else(|| {
                failed(crate::language::i18n_catalog::desktop::capture_required(
                    language,
                ))
            })?;
            #[cfg(target_os = "macos")]
            let missing_frame = snapshot.screenshot_frame_valid != Some(true);
            #[cfg(not(target_os = "macos"))]
            let missing_frame = self.capture.is_none();
            if missing_frame
                || self.window.bounds != window.bounds
                || snapshot.screenshot_frame_valid == Some(false)
            {
                return Err(failed(
                    crate::language::i18n_catalog::desktop::stale_capture(language),
                ));
            }
            if !point.iter().all(|v| v.is_finite() && *v >= 0.0)
                || point[0] >= f64::from(snapshot.screenshot_width.unwrap_or(0))
                || point[1] >= f64::from(snapshot.screenshot_height.unwrap_or(0))
            {
                return Err(failed("coordinate outside the captured image"));
            }
            Ok(())
        }
    }
}
fn validate_native_observation(
    platform: &str,
    kind: ObservationKind,
    options: &ObservationOptions,
) -> Result<(), ToolError> {
    if platform == "windows" && !matches!(kind, ObservationKind::Ax) && options.emit == Some(false)
    {
        return Err(failed(
            "Windows screenshots are displayed by Sky; emit: false is unavailable.",
        ));
    }
    Ok(())
}

fn validate_native_action(platform: &str, action: &Action) -> Result<(), ToolError> {
    match (platform, action) {
        ("linux", Action::SetValue { .. }) => Err(failed(
            "setValue is unavailable on Linux; use click, pressKey, and typeText.",
        )),
        ("linux" | "windows", Action::SelectText { .. }) => Err(failed(format!(
            "selectText is unavailable on {}.",
            if platform == "linux" {
                "Linux"
            } else {
                "Windows"
            }
        ))),
        (
            "linux" | "windows",
            Action::Paste {
                options: PasteOptions {
                    format: Some(format),
                },
                ..
            },
        ) if !matches!(format, PasteFormat::Text) => Err(failed(format!(
            "{} paste supports only text format.",
            if platform == "linux" {
                "Linux"
            } else {
                "Windows"
            }
        ))),
        (
            "linux",
            Action::Scroll {
                distance: Some(Distance::Pages(_)),
                ..
            },
        ) => Err(failed("Linux scroll accepts { pixels }, not pages.")),
        (
            "mac",
            Action::Scroll {
                distance: Some(Distance::Pixels { .. }),
                ..
            },
        ) => Err(failed("macOS scroll accepts pages, not pixels.")),
        (
            "mac",
            Action::Scroll {
                distance: Some(Distance::Pages(pages)),
                ..
            },
        ) if !pages.is_finite() || *pages <= 0.0 => {
            Err(failed("pages must be a finite number > 0"))
        }
        (
            "windows",
            Action::Scroll {
                target: Position::Point(_),
                distance: Some(Distance::Pixels { pixels }),
                ..
            },
        ) => {
            if !pixels.is_finite() || *pixels <= 0.0 {
                Err(failed("pixels must be a positive finite number."))
            } else {
                Ok(())
            }
        }
        ("windows", Action::Scroll { .. }) => Err(failed(
            "Windows scroll requires a point and a { pixels } distance.",
        )),
        _ => Ok(()),
    }
}

fn linux_scroll_pixels(pixels: f64) -> Result<u16, ToolError> {
    if !pixels.is_finite()
        || pixels.fract() != 0.0
        || !(1.0..=f64::from(u16::MAX)).contains(&pixels)
    {
        return Err(failed("pixels must be an integer between 1 and 65535"));
    }
    Ok(pixels as u16)
}

fn windows_scroll_point(point: [f64; 2]) -> Result<[f64; 2], ToolError> {
    if !point.iter().all(|coordinate| coordinate.is_finite()) {
        return Err(failed("scroll coordinates must be finite numbers"));
    }
    // Round screenshot coordinates before validating their captured-image bounds.
    // JavaScript Math.round chooses positive infinity at a negative half.
    Ok(point.map(|coordinate| {
        let floor = coordinate.floor();
        if coordinate - floor >= 0.5 {
            floor + 1.0
        } else {
            floor
        }
    }))
}

async fn window_rows(
    windows: Vec<WindowInfo>,
    language: Language,
) -> Result<Vec<(Option<u32>, Value)>, ToolError> {
    if windows.is_empty() {
        return Ok(Vec::new());
    }
    tokio::task::spawn_blocking(move || {
        #[cfg(not(target_os = "macos"))]
        let _ = language;
        let mut owners = HashMap::new();
        windows
            .into_iter()
            .map(|window| {
                let mut row = window_info(&window);
                if let Some(pid) = window.pid {
                    let owner = owners.entry(pid).or_insert_with(|| {
                        crate::identity::process(pid)?;
                        #[cfg(target_os = "macos")]
                        return crate::macos::permission_subject::window_owner(
                            i32::try_from(pid).map_err(failed)?,
                            language,
                        );
                        #[cfg(not(target_os = "macos"))]
                        Ok::<(), ToolError>(())
                    });
                    match owner {
                        Ok(_owner) => {
                            row["bindable"] = json!(true);
                            #[cfg(target_os = "macos")]
                            {
                                row["applicationId"] = json!(_owner.identity.application_id);
                                row["appPath"] = json!(_owner.display.app_path);
                            }
                        }
                        Err(error) => {
                            row["bindingError"] = json!(error.to_string());
                        }
                    }
                }
                (window.pid, row)
            })
            .collect()
    })
    .await
    .map_err(failed)
}

fn window_info(window: &WindowInfo) -> Value {
    let mut row = json!({"id":window.window_id,"app":window.app_name,"pid":window.pid,"bindable":false,"title":window.title,"isOnScreen":window.is_on_screen,"minimized":window.minimized,"onCurrentSpace":window.on_current_space,"zIndex":window.z_index});
    if window.pid.is_none() {
        row["bindingError"] = json!("window process identity unavailable");
    }
    row
}

#[cfg(all(test, target_os = "macos"))]
#[tokio::test]
async fn window_inventory_marks_the_cli_test_process_as_unbindable() {
    use cua_driver_contract::WindowBounds;
    use objc2_app_kit::NSRunningApplication;

    let pid = std::process::id();
    // A live Unix process is not necessarily registered as an AppKit application.
    let app =
        NSRunningApplication::runningApplicationWithProcessIdentifier(pid.try_into().unwrap());
    let expected_error = if let Some(app) = app {
        assert!(
            app.bundleIdentifier().is_none(),
            "the fixture is not an app bundle"
        );
        "tool failed: window owner has no resolved application bundle identity"
    } else {
        "tool failed: window owner application is no longer running"
    };
    let rows = window_rows(
        vec![WindowInfo {
            window_id: 42,
            pid: Some(pid),
            app_name: "unbundled test process".into(),
            title: String::new(),
            bounds: WindowBounds {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 100.0,
            },
            is_on_screen: true,
            z_index: None,
            layer: None,
            minimized: None,
            current_space_id: None,
            on_current_space: None,
            space_ids: None,
        }],
        Language::EN,
    )
    .await
    .unwrap();
    let [(owner, row)] = rows.as_slice() else {
        panic!("expected one window inventory entry");
    };
    assert_eq!(*owner, Some(pid));
    assert_eq!(row["id"], 42);
    assert_eq!(row["pid"], pid);
    assert_eq!(row["bindable"], false);
    assert_eq!(row["bindingError"], expected_error);
}
fn decode<T: DeserializeOwned>(result: CallResult) -> Result<T, ToolError> {
    serde_json::from_value(
        result
            .structured_content
            .ok_or_else(|| failed("native structured output unavailable"))?,
    )
    .map_err(|error| ToolError::OutcomeUnknown(format!("invalid native result: {error}")))
}
fn failed(error: impl std::fmt::Display) -> ToolError {
    ToolError::Failed(error.to_string())
}
pub(crate) fn display_diff(previous: Option<&str>, current: &str, language: Language) -> String {
    let Some(previous) = previous else {
        return current.into();
    };
    if previous == current {
        return crate::language::i18n_catalog::desktop::ax_unchanged(language).into();
    }
    let old: std::collections::HashSet<_> = previous.lines().collect();
    let new: std::collections::HashSet<_> = current.lines().collect();
    let changes: Vec<_> = previous
        .lines()
        .filter(|line| !new.contains(line))
        .map(|line| format!("- {line}"))
        .chain(
            current
                .lines()
                .filter(|line| !old.contains(line))
                .map(|line| format!("+ {line}")),
        )
        .collect();
    let label = crate::language::i18n_catalog::desktop::ax_changes_header(language);
    let diff = format!("{label}:\n{}", changes.join("\n"));
    if changes.is_empty() || diff.len() >= current.len() {
        current.into()
    } else {
        diff
    }
}

fn app_id(app: &AppInfo) -> String {
    use sha2::{Digest, Sha256};
    if cfg!(target_os = "windows")
        && app.kind.as_deref() != Some("uwp")
        && let Some(path) = &app.launch_path
    {
        return format!("launch:{}", hex::encode(Sha256::digest(path.as_bytes())));
    }
    if let Some(bundle) = &app.bundle_id {
        return bundle.clone();
    }
    if let Some(path) = &app.launch_path {
        return format!("launch:{}", hex::encode(Sha256::digest(path.as_bytes())));
    }
    format!("pid:{}", app.pid)
}

fn launch_args(app: &str, inventory: &[AppInfo], language: Language) -> Result<Value, ToolError> {
    let mut matches = inventory
        .iter()
        .filter(|candidate| app_id(candidate) == app);
    let target = matches.next().ok_or_else(|| {
        failed(crate::language::i18n_catalog::desktop::launch_app_missing(
            language,
        ))
    })?;
    if matches.next().is_some() {
        return Err(failed(
            crate::language::i18n_catalog::desktop::launch_app_ambiguous(language),
        ));
    }
    if target.kind.as_deref() == Some("uwp")
        && let Some(bundle) = target
            .bundle_id
            .as_ref()
            .filter(|bundle| bundle.contains('!'))
    {
        Ok(json!({"aumid":bundle}))
    } else if let Some(path) = &target.launch_path {
        Ok(json!({"launch_path":path}))
    } else {
        Err(failed(
            crate::language::i18n_catalog::desktop::launch_unavailable(language),
        ))
    }
}
