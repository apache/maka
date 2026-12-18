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

//! File chooser handles belong to an existing tab, document and invocation turn.

use super::{
    BrowserCall, BrowserIdentity, Browsers, Cdp, Tab, TabConnection, check_input, failed, origin,
};
use crate::protocol::{BrowserFileChooserOptions, Handle};
use cua_driver_core::browser::cdp_ws::CdpEvent;
use futures_util::{FutureExt, future::BoxFuture, future::Shared};
use maka_agent_facts::language::Language;
use maka_agent_facts::tools::ToolError;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, Weak};
use std::{collections::HashMap, time::Duration};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Scope {
    owner: uuid::Uuid,
    browser: BrowserIdentity,
    tab: String,
    frame: String,
    loader: String,
    turn: String,
}

impl Scope {
    pub(super) fn capture(
        owner: uuid::Uuid,
        tab: &Tab,
        document: &origin::DocumentIdentity,
        turn: &str,
    ) -> Result<Self, ToolError> {
        Ok(Self {
            owner,
            browser: tab.identity()?.browser,
            tab: tab.info.id.clone(),
            frame: document.frame_id().into(),
            loader: document.loader_id().into(),
            turn: turn.into(),
        })
    }

    fn check(&self, current: &Self) -> Result<(), ToolError> {
        if self.owner != current.owner || self.browser != current.browser || self.tab != current.tab
        {
            return Err(failed(format!("File chooser belongs to tab {}", self.tab)));
        }
        if self.turn != current.turn {
            return Err(failed("File chooser belongs to an earlier invocation turn"));
        }
        if self.frame != current.frame || self.loader != current.loader {
            return Err(failed("File chooser document is no longer current"));
        }
        Ok(())
    }
}

#[derive(Clone)]
struct Selection {
    scope: Scope,
    backend_node: u64,
    multiple: bool,
    frame: Option<FrameFence>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FrameFence {
    id: String,
    loader: String,
}

impl FrameFence {
    fn find(tree: &Value, id: &str) -> Option<Self> {
        let frame = &tree["frame"];
        if frame["id"].as_str() == Some(id) {
            return Some(Self {
                id: id.into(),
                loader: frame["loaderId"]
                    .as_str()
                    .filter(|loader| !loader.is_empty())?
                    .into(),
            });
        }
        tree["childFrames"]
            .as_array()?
            .iter()
            .find_map(|child| Self::find(child, id))
    }
}

#[derive(Clone)]
struct Opened {
    backend_node: u64,
    multiple: bool,
    frame: Option<String>,
}

fn opened(event: &CdpEvent) -> Option<Result<Opened, ToolError>> {
    if event.method != "Page.fileChooserOpened" {
        return None;
    }
    let backend_node = event.params["backendNodeId"]
        .as_u64()
        .filter(|value| *value > 0)?;
    if event.session_id.is_some() || event.source_target_id.is_some() {
        return Some(Err(failed(
            "File uploads in out-of-process frames are not supported.",
        )));
    }
    Some(Ok(Opened {
        backend_node,
        multiple: event.params["mode"] == "selectMultiple",
        frame: event.params["frameId"].as_str().map(str::to_owned),
    }))
}

type Effect = Shared<BoxFuture<'static, Result<(), ToolError>>>;
pub(super) type Wait = Shared<BoxFuture<'static, Result<Value, ToolError>>>;

enum Cleanup {
    Uninstalled(Cdp),
    Ready(Cdp),
    Pending(Effect),
}

struct Pending {
    cancellation: CancellationToken,
    completion: Wait,
    cleanup: Cleanup,
}

#[derive(Default)]
struct State {
    closed: bool,
    pending: HashMap<uuid::Uuid, Pending>,
    selections: HashMap<String, Selection>,
    failure: Option<ToolError>,
}

/// Chooser handles for one existing Tab, not a permission store. The original
/// Host settlement owns each exact pending completion.
#[derive(Clone, Default)]
pub(super) struct Store {
    state: Arc<Mutex<State>>,
}

fn uncertain(error: &ToolError) -> bool {
    matches!(
        error,
        ToolError::Persistence(_)
            | ToolError::CleanupUnconfirmed(_)
            | ToolError::OutcomeUnknown(_)
            | ToolError::OperationUnknown { .. }
            | ToolError::OperationCleanupUnconfirmed { .. }
    )
}

impl Store {
    pub(super) async fn arm(
        &self,
        socket: Cdp,
        scope: Scope,
        timeout: Duration,
        cancellation: CancellationToken,
    ) -> Result<Wait, ToolError> {
        let id = uuid::Uuid::new_v4();
        let cancelled = cancellation.clone();
        let (started, ready) = oneshot::channel();
        let retained = Arc::downgrade(&self.state);
        let active_socket = socket.clone();
        let future = async move {
            let installed = async {
                check_input(&cancelled)?;
                active_socket
                    .raw_call(None, "Page.enable", json!({}))
                    .await
                    .map_err(Cdp::failure)?;
                check_input(&cancelled)?;
                mark_interception(&retained, id, true)?;
                if let Err(error) = active_socket
                    .raw_call(
                        None,
                        "Page.setInterceptFileChooserDialog",
                        json!({"enabled":true}),
                    )
                    .await
                {
                    let error = Cdp::failure(error);
                    if !uncertain(&error) {
                        mark_interception(&retained, id, false)?;
                    }
                    return Err(error);
                }
                Ok(())
            }
            .await;
            // Original begins observing after the interception ACK. Subscribe
            // before publishing arm readiness, so the following click cannot
            // precede this subscription. Earlier events are not replayed.
            let mut events = active_socket.connection.subscribe();
            let _ = started.send(installed.clone());
            let result = match installed {
                Ok(()) => {
                    wait_event(&active_socket, &scope, &mut events, timeout, &cancelled).await
                }
                Err(error) => Err(error),
            };
            let result = match result {
                Ok(selection) => {
                    let chooser = uuid::Uuid::new_v4().to_string();
                    let multiple = selection.multiple;
                    if let Some(state) = retained.upgrade() {
                        let mut state = state.lock().expect("file chooser state poisoned");
                        if state.closed {
                            Err(failed("File chooser Session closed"))
                        } else {
                            state.selections.insert(chooser.clone(), selection);
                            Ok(json!({"fileChooserId":chooser,"isMultiple":multiple}))
                        }
                    } else {
                        Err(failed("File chooser Session closed"))
                    }
                }
                Err(error) => Err(error),
            };
            let cleanup = cleanup_wait(&retained, id).await;
            let final_result = match (result, cleanup) {
                (Err(error), _) if uncertain(&error) => Err(error),
                (_, Err(error)) => Err(error),
                (result, Ok(())) => result,
            };
            if let Some(state) = retained.upgrade() {
                let mut state = state.lock().expect("file chooser state poisoned");
                if let Err(error) = &final_result
                    && uncertain(error)
                {
                    state.failure.get_or_insert_with(|| error.clone());
                }
                state.pending.remove(&id);
            }
            final_result
        }
        .boxed()
        .shared();
        {
            let mut state = self.state.lock().expect("file chooser state poisoned");
            if state.closed {
                return Err(failed("File chooser Session closed"));
            }
            if let Some(error) = &state.failure {
                return Err(error.clone());
            }
            state.pending.insert(
                id,
                Pending {
                    cancellation,
                    completion: future.clone(),
                    cleanup: Cleanup::Uninstalled(socket),
                },
            );
        }
        // Drive installation while the Session lock is still held. The same
        // future is retained before polling; a click can follow only after ACK.
        let mut driven = future.clone();
        let installation = tokio::select! {
            result = &mut driven => return result.map(|_| future),
            installed = ready => installed.map_err(|_| failed("File chooser installation observer ended"))?,
        };
        match installation {
            Ok(()) => Ok(future),
            Err(error) => match future.await {
                Err(cause) if uncertain(&cause) => Err(cause),
                _ => Err(error),
            },
        }
    }

    fn selection(&self, id: &str, scope: &Scope, files: &[String]) -> Result<Selection, ToolError> {
        let state = self.state.lock().expect("file chooser state poisoned");
        if state.closed {
            return Err(failed("File chooser Session closed"));
        }
        if let Some(error) = &state.failure {
            return Err(error.clone());
        }
        let selection = state
            .selections
            .get(id)
            .ok_or_else(|| failed(format!("Unknown file chooser id \"{id}\"")))?;
        selection.scope.check(scope)?;
        if files.is_empty() {
            return Err(failed("fileChooser.setFiles requires at least one file"));
        }
        if !selection.multiple && files.len() > 1 {
            return Err(failed("File chooser does not accept multiple files"));
        }
        Ok(selection.clone())
    }

    fn consume(&self, id: &str) {
        self.state.lock().unwrap().selections.remove(id);
    }

    fn held(
        &self,
        id: &str,
        tab: &Tab,
        owner: uuid::Uuid,
        turn: &str,
        files: &[String],
    ) -> Result<Selection, ToolError> {
        let selection = {
            let state = self.state.lock().expect("file chooser state poisoned");
            if state.closed {
                return Err(failed("File chooser Session closed"));
            }
            if let Some(error) = &state.failure {
                return Err(error.clone());
            }
            state
                .selections
                .get(id)
                .cloned()
                .ok_or_else(|| failed(format!("Unknown file chooser id \"{id}\"")))?
        };
        let current = Scope {
            owner,
            browser: tab.identity()?.browser,
            tab: tab.info.id.clone(),
            turn: turn.into(),
            ..selection.scope.clone()
        };
        // Validate the issued object and count before browser I/O or approval.
        self.selection(id, &current, files)
    }

    #[allow(dead_code)]
    fn consumed(&self, id: &str) {
        self.state
            .lock()
            .expect("file chooser state poisoned")
            .selections
            .remove(id);
    }

    #[allow(dead_code)]
    fn quarantine(&self, error: &ToolError) {
        if uncertain(error) {
            self.state
                .lock()
                .expect("file chooser state poisoned")
                .failure
                .get_or_insert_with(|| error.clone());
        }
    }

    pub(super) fn begin_close(&self) {
        let mut state = self.state.lock().expect("file chooser state poisoned");
        state.closed = true;
        state.selections.clear();
        for pending in state.pending.values() {
            pending.cancellation.cancel();
        }
    }

    pub(super) async fn close(&self) -> Result<(), ToolError> {
        let pending = {
            let mut state = self.state.lock().expect("file chooser state poisoned");
            state.closed = true;
            state.selections.clear();
            state
                .pending
                .values()
                .map(|pending| {
                    pending.cancellation.cancel();
                    pending.completion.clone()
                })
                .collect::<Vec<_>>()
        };
        let mut failure = None;
        for future in pending {
            if let Err(error) = future.await
                && uncertain(&error)
            {
                failure.get_or_insert(error);
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        match &self
            .state
            .lock()
            .expect("file chooser state poisoned")
            .failure
        {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }
}

fn mark_interception(
    state: &Weak<Mutex<State>>,
    id: uuid::Uuid,
    enabled: bool,
) -> Result<(), ToolError> {
    let state = state
        .upgrade()
        .ok_or_else(|| failed("File chooser lost its owner"))?;
    let mut state = state.lock().expect("file chooser state poisoned");
    let pending = state
        .pending
        .get_mut(&id)
        .ok_or_else(|| failed("File chooser wait is no longer tracked"))?;
    match &pending.cleanup {
        Cleanup::Uninstalled(socket) if enabled => pending.cleanup = Cleanup::Ready(socket.clone()),
        Cleanup::Ready(socket) if !enabled => {
            pending.cleanup = Cleanup::Uninstalled(socket.clone())
        }
        Cleanup::Pending(_) => {
            return Err(ToolError::CleanupUnconfirmed(
                "File chooser interception changed while cleanup was pending".into(),
            ));
        }
        _ => {}
    }
    Ok(())
}

async fn cleanup_wait(state: &Weak<Mutex<State>>, id: uuid::Uuid) -> Result<(), ToolError> {
    let Some(state) = state.upgrade() else {
        return Err(ToolError::CleanupUnconfirmed(
            "File chooser cleanup lost its actual owner".into(),
        ));
    };
    let future = {
        let mut state = state.lock().expect("file chooser state poisoned");
        let pending = state
            .pending
            .get_mut(&id)
            .ok_or_else(|| failed("File chooser wait is no longer tracked"))?;
        match &pending.cleanup {
            Cleanup::Uninstalled(_) => return Ok(()),
            Cleanup::Pending(future) => future.clone(),
            Cleanup::Ready(socket) => {
                let socket = socket.clone();
                let future = async move {
                    socket
                        .raw_call(
                            None,
                            "Page.setInterceptFileChooserDialog",
                            json!({"enabled":false}),
                        )
                        .await
                        .map(|_| ())
                        .map_err(|error| {
                            let error = Cdp::failure(error);
                            if uncertain(&error) {
                                error
                            } else {
                                ToolError::CleanupUnconfirmed(format!(
                                    "File chooser interception cleanup failed: {error}"
                                ))
                            }
                        })
                }
                .boxed()
                .shared();
                pending.cleanup = Cleanup::Pending(future.clone());
                future
            }
        }
    };
    future.await
}

async fn wait_event(
    socket: &Cdp,
    scope: &Scope,
    events: &mut tokio::sync::mpsc::UnboundedReceiver<CdpEvent>,
    timeout: Duration,
    cancellation: &CancellationToken,
) -> Result<Selection, ToolError> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        check_input(cancellation)?;
        if tokio::time::Instant::now() >= deadline {
            return Err(failed(format!(
                "Timed out after {}ms waiting for file chooser.",
                timeout.as_millis()
            )));
        }
        let event = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(failed("File chooser wait cancelled")),
            event = tokio::time::timeout_at(deadline, events.recv()) => event.map_err(|_| failed(format!("Timed out after {}ms waiting for file chooser.", timeout.as_millis())))?.ok_or_else(|| failed("File chooser event stream ended"))?,
        };
        if event.session_id.is_none()
            && event.source_target_id.is_none()
            && ((event.method == "Page.frameNavigated"
                && event.params["frame"]["id"] == scope.frame)
                || event.method == "Inspector.detached")
        {
            return Err(failed("File chooser document changed or detached"));
        }
        let Some(event) = opened(&event) else {
            continue;
        };
        let event = event?;
        let tree = socket
            .observe_in(None, "Page.getFrameTree", json!({}))
            .await?;
        let root = FrameFence::find(&tree["frameTree"], &scope.frame)
            .ok_or_else(|| failed("File chooser main document is no longer present"))?;
        if root.loader != scope.loader {
            return Err(failed("File chooser document is no longer current"));
        }
        let frame = event
            .frame
            .map(|id| {
                FrameFence::find(&tree["frameTree"], &id)
                    .ok_or_else(|| failed("File chooser frame document is no longer current"))
            })
            .transpose()?;
        return Ok(Selection {
            scope: scope.clone(),
            backend_node: event.backend_node,
            multiple: event.multiple,
            frame,
        });
    }
}

fn required_completion(result: Result<Value, ToolError>) -> Result<(), ToolError> {
    match result {
        Err(error) if uncertain(&error) => Err(error),
        _ => Ok(()),
    }
}

fn provenance_supported(_tab: &Tab) -> Result<(), ToolError> {
    Ok(())
}

impl Browsers {
    pub(crate) async fn prepare_file_chooser(
        &mut self,
        handle: Handle,
        options: BrowserFileChooserOptions,
        invocation: &crate::InvocationContext<'_>,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<crate::InvocationCompletion, ToolError> {
        let timeout = options.timeout()?;
        let Handle::Tab(handle) = handle else {
            return Err(failed("File chooser wait requires a browser tab"));
        };
        let tab = self
            .targets
            .get(&handle)
            .ok_or_else(|| failed("stale_tab: bind it again"))?;
        // This producer declaration is a provenance feature, not permission.
        // Missing support refuses before any chooser interception is sent.
        provenance_supported(tab)?;
        let identity = tab.identity()?;
        self.use_tab(&identity).await?;
        let tab = self
            .targets
            .get_mut(&handle)
            .expect("checked file chooser tab");
        tab.last_turn = invocation.turn().into();
        tab.last_execution = invocation.execution_correlation().clone();
        tab.authorize(None, invocation, cancellation, language)
            .await?;
        tab.verify(BrowserCall::new(invocation, cancellation, language))
            .await?;
        let document = tab.document_identity().await?;
        let proof = tab
            .origin_proof
            .clone()
            .ok_or_else(|| failed("File chooser requires its admitted current document"))?;
        proof.check_current(tab).await?;
        let settlement = invocation
            .operation_settlement()
            .ok_or_else(|| failed("File chooser waits require original Host settlement custody"))?;
        if tab.document_identity().await? != document {
            return Err(failed(
                "File chooser document changed during Host service admission",
            ));
        }
        let scope = Scope::capture(self.owner, tab, &document, invocation.turn())?;
        let store = tab.filechoosers.get_or_insert_with(Store::default).clone();
        let stop = cancellation.child_token();
        let socket = tab
            .connection
            .as_ref()
            .map(TabConnection::socket)
            .expect("verified file chooser socket")
            .clone();
        let future = store.arm(socket, scope, timeout, stop.clone()).await?;
        let retained = future.clone();
        if let Err((error, pending)) =
            settlement.retain_checked(Box::pin(async move { required_completion(retained.await) }))
        {
            stop.cancel();
            let original = future.await;
            let cleanup = pending.await;
            return match (original, cleanup) {
                (Err(cause), _) if uncertain(&cause) => Err(cause),
                (_, Err(cause)) => Err(cause),
                _ => Err(error),
            };
        }
        Ok(crate::InvocationCompletion::pending(future))
    }
}

impl Tab {
    pub(super) async fn cleanup_filechoosers(&mut self) -> Result<(), ToolError> {
        if let Some(store) = &self.filechoosers {
            store.close().await?;
            self.filechoosers = None;
        }
        Ok(())
    }
}

impl Tab {
    pub(super) fn check_upload_support(&self) -> Result<(), ToolError> {
        Ok(())
    }
}

impl Browsers {
    pub(crate) async fn set_file_chooser_files(
        &mut self,
        handle: Handle,
        chooser: String,
        files: Vec<String>,
        options: BrowserFileChooserOptions,
        call: BrowserCall<'_>,
    ) -> Result<Value, ToolError> {
        let BrowserCall {
            invocation,
            cancellation,
            language,
        } = call;
        options.timeout()?;
        let Handle::Tab(handle) = handle else {
            return Err(failed("File chooser upload requires a browser tab"));
        };
        let tab = self
            .targets
            .get(&handle)
            .ok_or_else(|| failed("stale_tab: bind it again"))?;
        let identity = tab.identity()?;
        self.use_tab(&identity).await?;
        let tab = self.targets.get_mut(&handle).expect("checked upload tab");
        tab.last_turn = invocation.turn().into();
        tab.last_execution = invocation.execution_correlation().clone();
        let store = tab
            .filechoosers
            .as_ref()
            .ok_or_else(|| failed(format!("Unknown file chooser id \"{chooser}\"")))?
            .clone();
        let held = store.held(&chooser, tab, self.owner, invocation.turn(), &files)?;
        tab.authorize(None, invocation, cancellation, language)
            .await?;
        tab.verify(BrowserCall::new(invocation, cancellation, language))
            .await?;
        let current = tab.document_identity().await?;
        held.scope.check(&Scope::capture(
            self.owner,
            tab,
            &current,
            invocation.turn(),
        )?)?;
        let proof = tab
            .origin_proof
            .clone()
            .ok_or_else(|| failed("Browser file upload requires its admitted current document"))?;
        proof.check_current(tab).await?;

        let authorization = invocation
            .browser_authorization()
            .ok_or_else(|| failed("Browser file upload requires Host authorization"))?;
        let request = crate::BrowserUploadRequest {
            document: tab.document(),
            source_origin: proof.origin(),
            files,
        };
        let snapshots = authorization
            .prepare_upload(request.clone(), cancellation.clone())
            .await?;
        if snapshots.len() != request.files.len() {
            return Err(failed(
                "Host upload snapshot count does not match the admitted input",
            ));
        }

        let cancel_stage = cancellation.clone();
        let (staging, staged_paths) =
            tokio::task::spawn_blocking(move || stage_upload_snapshots(snapshots, &cancel_stage))
                .await
                .map_err(failed)??;

        let recheck: Result<(), ToolError> = async {
            check_input(cancellation)?;
            let current = tab.document_identity().await?;
            held.scope.check(&Scope::capture(
                self.owner,
                tab,
                &current,
                invocation.turn(),
            )?)?;
            let socket = tab
                .connection
                .as_ref()
                .map(TabConnection::socket)
                .expect("verified upload socket")
                .clone();
            if let Some(expected_frame) = &held.frame {
                let tree = socket
                    .request_in(None, "Page.getFrameTree", json!({}))
                    .await?;
                let live_frame = FrameFence::find(&tree["frameTree"], &expected_frame.id)
                    .ok_or_else(|| failed("File chooser frame document is no longer current"))?;
                if &live_frame != expected_frame {
                    return Err(failed("File chooser frame document is no longer current"));
                }
            }
            proof.check_current(tab).await?;
            authorization
                .check_upload(request, cancellation.clone())
                .await?;
            check_input(cancellation)?;
            Ok(())
        }
        .await;
        if let Err(err) = recheck {
            let _ = tokio::task::spawn_blocking(move || drop(staging)).await;
            return Err(err);
        }

        let socket = tab
            .connection
            .as_ref()
            .map(TabConnection::socket)
            .expect("verified upload socket")
            .clone();
        let is_extension = matches!(tab.provider, super::provider::Provider::Extension { .. });
        let set_res = socket
            .request_in(
                None,
                "DOM.setFileInputFiles",
                json!({
                    "files": staged_paths,
                    "backendNodeId": held.backend_node,
                }),
            )
            .await
            .map_err(|err| {
                if is_extension && err.to_string().to_ascii_lowercase().contains("not allowed") {
                    failed(
                        r#"Browser file upload via the Maka Chrome extension was rejected ("Not allowed"). Open chrome://extensions, click Details under Maka, and enable "Allow access to file URLs"."#,
                    )
                } else {
                    err
                }
            });
        if let Err(err) = set_res {
            let _ = tokio::task::spawn_blocking(move || drop(staging)).await;
            return Err(err);
        }
        tab.upload_staging.push(staging);
        store.consume(&chooser);
        Ok(json!({"uploaded": staged_paths.len()}))
    }
}

const UPLOAD_STAGE_CHUNK_BYTES: usize = 64 * 1024;

fn stage_upload_snapshots(
    snapshots: Vec<crate::BrowserUploadFile>,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<(tempfile::TempDir, Vec<String>), ToolError> {
    use std::io::Write;
    let staging = tempfile::Builder::new()
        .prefix("maka-upload-")
        .tempdir()
        .map_err(failed)?;
    let mut staged_paths = Vec::with_capacity(snapshots.len());
    for (idx, file) in snapshots.into_iter().enumerate() {
        check_input(cancellation)?;
        let safe_name = std::path::Path::new(&file.name)
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty() && *n != "." && *n != "..")
            .unwrap_or("upload.bin");
        let slot = staging.path().join(idx.to_string());
        std::fs::create_dir_all(&slot).map_err(failed)?;
        let dest = slot.join(safe_name);
        let mut out = std::fs::File::create(&dest).map_err(failed)?;
        let total = file.resource.bytes();
        let mut offset = 0usize;
        while offset < total {
            check_input(cancellation)?;
            let end = offset.saturating_add(UPLOAD_STAGE_CHUNK_BYTES).min(total);
            let chunk = file.resource.read(offset..end).map_err(failed)?;
            if chunk.is_empty() {
                return Err(failed(
                    "Host upload snapshot ended before its declared length",
                ));
            }
            out.write_all(&chunk).map_err(failed)?;
            offset = offset.saturating_add(chunk.len());
        }
        out.flush().map_err(failed)?;
        staged_paths.push(dest.to_string_lossy().into_owned());
    }
    Ok((staging, staged_paths))
}

#[cfg(test)]
mod upload_staging_tests {
    use super::*;
    use std::sync::Arc;

    struct ChunkedResource {
        data: Vec<u8>,
        max_chunk: usize,
    }

    impl maka_capabilities::call::ReadResource for ChunkedResource {
        fn resource_type(&self) -> maka_plugin_core::contract::ResourceType {
            maka_plugin_core::contract::ResourceType {
                name: "upload".into(),
                version: 1,
            }
        }

        fn bytes(&self) -> usize {
            self.data.len()
        }

        fn metadata(&self) -> Value {
            json!({})
        }

        fn read(&self, range: std::ops::Range<usize>) -> Result<Vec<u8>, String> {
            if range.end.saturating_sub(range.start) > self.max_chunk {
                return Err(format!("read exceeds {} byte limit", self.max_chunk));
            }
            Ok(self.data[range].to_vec())
        }
    }

    #[test]
    fn stages_files_larger_than_64kib_across_multiple_chunks() {
        let payload: Vec<u8> = (0..(150 * 1024 + 37)).map(|i| (i % 251) as u8).collect();
        let file = crate::BrowserUploadFile {
            name: "nested/report.bin".into(),
            resource: Arc::new(ChunkedResource {
                data: payload.clone(),
                max_chunk: 64 * 1024,
            }),
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        let (_dir, paths) = stage_upload_snapshots(vec![file], &cancel).unwrap();
        assert_eq!(paths.len(), 1);
        assert!(
            paths[0].ends_with("/0/report.bin"),
            "unexpected path {}",
            paths[0]
        );
        assert_eq!(std::fs::read(&paths[0]).unwrap(), payload);
    }
}
