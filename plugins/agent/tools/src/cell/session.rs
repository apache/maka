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

use super::{CodeInput, WaitInput};
use crate::availability::Availability;
use crate::{CodeExecutor, PreparedEffect, ToolCatalog, ToolDefinition};
use futures_util::FutureExt;
use maka_agent_facts::{
    cells::*,
    durable::{ContentRef, FactId, UnixMillis},
    tool_call::ToolRejection,
    tool_output::{ImageOutput, OperationReply, ToolContent, ToolOutput, ToolSuccess},
    tools::{ToolError, ToolExecutor, ToolFuture},
};
use maka_code_runtime::{
    AuthorizedImages, CellContext, CellOutput, CellResult, CellStore, ImageAuthorizer, ToolMetadata,
};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use uuid::Uuid;

pub type CellFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, ToolError>> + Send + 'a>>;
#[derive(Clone, Debug)]
pub struct CellChange {
    pub id: FactId,
    pub at: UnixMillis,
    pub event: CellEvent,
}
impl CellChange {
    pub fn new(event: CellEvent, at: UnixMillis) -> Self {
        Self {
            id: FactId::new(),
            at,
            event,
        }
    }
}
#[derive(Clone)]
pub struct CellContent {
    pub reference: ContentRef,
    pub bytes: Vec<u8>,
}
impl CellContent {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self {
            reference: ContentRef {
                digest: maka_agent_facts::artifact::content_digest(&bytes),
                bytes: bytes.len() as u64,
            },
            bytes,
        }
    }
    pub fn json(value: &impl Serialize) -> Result<Self, ToolError> {
        serde_json::to_vec(value)
            .map(Self::new)
            .map_err(persistence)
    }
}
/// An actual Native owner supplies this port and retains its original work custody.
/// It validates canonical CellStarted/ChildPrepared before invoking the Host.
/// The Host journals its original CallerIntent before final admission; Cell binding
/// and receipt observations may arrive later, including after observer loss.
/// A persisted CellOwner or this trait's Rust implementation is not itself a Host grant.
pub trait CellPersistence: Send + Sync {
    fn owner(&self) -> CellOwner;
    fn now(&self) -> UnixMillis;
    fn append(&self, changes: Vec<CellChange>, contents: Vec<CellContent>) -> CellFuture<'_, ()>;
    fn read(&self, cell: CellId) -> CellFuture<'_, Option<CellView>>;
    fn content(&self, cell: CellId, reference: ContentRef) -> CellFuture<'_, Vec<u8>>;
    /// Execute one new child under this Cell's original real capability. The
    /// adapter owns canonical ChildPrepared/Bound/Observed and original resources.
    fn invoke(
        &self,
        cell: CellId,
        operation: Uuid,
        name: String,
        input: Value,
        catalog: ToolCatalog,
        cancellation: CancellationToken,
    ) -> ToolFuture<ChildToolOutput>;
}

#[derive(Clone, Debug)]
pub struct ChildToolOutput {
    pub output: ToolOutput,
    pub images: Vec<ImageOutput>,
}

impl ChildToolOutput {
    pub fn computer_frame(reply: Box<OperationReply>, image: ImageOutput) -> Self {
        Self {
            output: ToolOutput::Operation(reply),
            images: vec![image],
        }
    }

    fn into_cell_value(self, context: &CellContext) -> Result<Value, ToolError> {
        match &self.output {
            ToolOutput::Audio(audio) => {
                context.authorize_media(
                    &audio.reference,
                    &audio.mime_type,
                    maka_agent_facts::artifact::ArtifactKind::Audio,
                );
            }
            ToolOutput::Video(video) => {
                context.authorize_media(
                    &video.reference,
                    &video.mime_type,
                    maka_agent_facts::artifact::ArtifactKind::Video,
                );
            }
            _ => {}
        }
        let operation = matches!(self.output, ToolOutput::Operation(_));
        let value = self.output.into_code_value().map_err(ToolError::Failed)?;
        if operation
            && !self.images.is_empty()
            && let Some(frame) = value.get("frame").and_then(|frame| frame.get("image"))
        {
            let [image]: [ImageOutput; 1] = self
                .images
                .try_into()
                .map_err(|_| ToolError::Failed("Expected one Computer frame image".into()))?;
            if &serde_json::to_value(&image).expect("image evidence is JSON") != frame {
                return Err(ToolError::Failed(
                    "Computer frame does not match the returned image".into(),
                ));
            }
            context.authorize_image(&image);
            context
                .emit(CellOutput::Image { image })
                .map_err(|error| ToolError::Failed(error.message))?;
        } else {
            for image in self.images {
                context.authorize_image(&image);
            }
        }
        Ok(value)
    }
}

impl From<ToolOutput> for ChildToolOutput {
    fn from(output: ToolOutput) -> Self {
        let images = match &output {
            ToolOutput::Image(image) => vec![image.clone()],
            _ => Vec::new(),
        };
        Self { output, images }
    }
}

#[derive(Default)]
struct DisplayProgress {
    shown: usize,
    omitted_indices: Vec<usize>,
}

#[derive(Clone)]
pub struct CodeCells(Arc<State>);
struct State {
    executor: CodeExecutor,
    store: CellStore,
    authorized_images: AuthorizedImages,
    live: Mutex<BTreeMap<CellId, Arc<Live>>>,
    displayed: Mutex<BTreeMap<CellId, DisplayProgress>>,
    starting: Mutex<BTreeSet<CellId>>,
    tasks: TaskTracker,
    physical_changes: watch::Sender<()>,
    active_nested: std::sync::atomic::AtomicUsize,
    cancellation: CancellationToken,
    execution: Arc<tokio::sync::RwLock<()>>,
    admission: tokio::sync::Mutex<()>,
}
impl State {
    fn is_idle(&self) -> bool {
        self.starting.lock().unwrap().is_empty()
            && self
                .live
                .lock()
                .unwrap()
                .values()
                .all(|c| c.done.borrow().is_some())
    }
}
struct StartingCell {
    state: Arc<State>,
    cell: CellId,
}
impl Drop for StartingCell {
    fn drop(&mut self) {
        self.state.starting.lock().unwrap().remove(&self.cell);
        self.state.physical_changes.send_replace(());
    }
}
struct ActiveNested {
    state: Arc<State>,
}
impl ActiveNested {
    fn enter(state: &Arc<State>) -> Self {
        state
            .active_nested
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        state.physical_changes.send_replace(());
        Self {
            state: state.clone(),
        }
    }
}
impl Drop for ActiveNested {
    fn drop(&mut self) {
        self.state
            .active_nested
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        self.state.physical_changes.send_replace(());
    }
}
struct Live {
    context: CellContext,
    cancel: CancellationToken,
    observer: tokio::sync::Mutex<()>,
    done: watch::Receiver<Option<Result<(), ToolError>>>,
    output: Mutex<Vec<CellOutput>>,
}
pub use maka_agent_facts::cells::CellObservation;

#[derive(Clone)]
pub struct CellAdmission {
    id: CellId,
    started: CellChange,
    source: CellContent,
}
impl CellAdmission {
    pub fn new(source: String, owner: CellOwner, at: UnixMillis) -> Self {
        let id = owner.cell_id().unwrap_or_default();
        let source = CellContent::new(source.into_bytes());
        let started = CellChange {
            id: id.started_fact_id(),
            at,
            event: CellEvent::Started {
                cell: id,
                owner,
                source: source.reference.clone(),
            },
        };
        Self {
            id,
            started,
            source,
        }
    }
    pub fn id(&self) -> CellId {
        self.id
    }
}
#[derive(Clone)]
pub struct ObservedCell {
    pub state: CellReplyState,
    pub observation: CellObservation,
    prior_output: Vec<CellOutput>,
    display_from: usize,
}
impl ObservedCell {
    pub fn display(&self) -> &[CellOutput] {
        match &self.observation {
            CellObservation::Running { content, .. }
            | CellObservation::Completed { content, .. } => {
                &content[self.display_from.min(content.len())..]
            }
            CellObservation::Interrupted { .. } => {
                &self.prior_output[self.display_from.min(self.prior_output.len())..]
            }
        }
    }
}

impl CodeCells {
    pub fn new(executor: CodeExecutor, store: CellStore) -> Self {
        Self::with_authorized_images(executor, store, AuthorizedImages::default())
    }

    pub fn with_image_authorizer(
        executor: CodeExecutor,
        store: CellStore,
        authorizer: Arc<dyn ImageAuthorizer>,
    ) -> Self {
        Self::with_authorized_images(executor, store, AuthorizedImages::with_verifier(authorizer))
    }

    fn with_authorized_images(
        executor: CodeExecutor,
        store: CellStore,
        authorized_images: AuthorizedImages,
    ) -> Self {
        Self(Arc::new(State {
            executor,
            store,
            authorized_images,
            live: Mutex::default(),
            displayed: Mutex::default(),
            starting: Mutex::default(),
            tasks: TaskTracker::new(),
            physical_changes: watch::channel(()).0,
            active_nested: std::sync::atomic::AtomicUsize::new(0),
            cancellation: CancellationToken::new(),
            execution: Arc::default(),
            admission: tokio::sync::Mutex::new(()),
        }))
    }
    pub fn fixed_schema_tokens(language: maka_agent_facts::execution::CodeLanguage) -> u64 {
        maka_agent_facts::context::measure::json_tokens(&[
            super::definition(language),
            super::wait_definition(),
        ])
    }

    pub fn render_tool_declaration(
        tool: &ToolDefinition,
        language: maka_agent_facts::execution::CodeLanguage,
    ) -> String {
        match language {
            maka_agent_facts::execution::CodeLanguage::JavaScript => {
                super::declarations::render_entry(tool)
            }
            maka_agent_facts::execution::CodeLanguage::Python => {
                super::declarations::python_entry(tool, true)
            }
        }
    }

    pub fn cell_definitions(&self, availability: &Availability) -> Vec<ToolDefinition> {
        Self::cell_definitions_for(availability, self.0.executor.language())
    }
    pub fn cell_definitions_for(
        availability: &Availability,
        language: maka_agent_facts::execution::CodeLanguage,
    ) -> Vec<ToolDefinition> {
        // Code Mode discovers deferred tools through ALL_TOOLS. Promoting
        // them into exec's description after a call invalidates the prefix.
        let visible_nested = availability.select(&BTreeSet::new()).nested();
        let all_nested = availability.all().nested();
        let visible_names: BTreeSet<_> = visible_nested
            .definitions()
            .map(|d| d.name.as_str())
            .collect();
        // Keep dynamic MCP server tool names out of exec's static description so
        // installing or removing MCP servers preserves the prompt prefix cache;
        // connected MCP tools remain callable via tools.mcp__* and inspectable in ALL_TOOLS.
        let deferred_nested: Vec<_> = all_nested
            .definitions()
            .filter(|d| !visible_names.contains(d.name.as_str()) && !d.name.starts_with("mcp__"))
            .map(|d| d.name.as_str())
            .collect();
        let mut exec = super::definition(language);
        if !exec.description.ends_with('\n') {
            exec.description.push('\n');
        }
        exec.description
            .push_str(&super::declarations(visible_nested.definitions(), language));
        let prefix = match language {
            maka_agent_facts::execution::CodeLanguage::JavaScript => "//",
            maka_agent_facts::execution::CodeLanguage::Python => "#",
        };
        if !deferred_nested.is_empty() {
            exec.description.push_str(&format!(
                "{prefix} Deferred tools callable via tools.<name>(input) (inspect schemas in ALL_TOOLS): {}\n",
                deferred_nested.join(", ")
            ));
        }
        exec.description.push_str(&format!(
            "{prefix} Connected MCP server tools (mcp__*) are also callable via tools.<name>(input) and listed in ALL_TOOLS.\n"
        ));
        vec![exec, super::wait_definition()]
    }
    pub fn prepare(
        &self,
        name: &str,
        input: &Value,
        catalog: ToolCatalog,
        port: Arc<dyn CellPersistence>,
        cancellation: CancellationToken,
        steering: CancellationToken,
    ) -> Result<PreparedEffect, ToolRejection> {
        let cells = self.clone();
        match name {
            "exec" => {
                let input = super::source(input, self.0.executor.language())?;
                Ok(PreparedEffect::new(move |effect_cancel| {
                    Box::pin(async move {
                        if cancellation.is_cancelled() {
                            return Err(ToolError::Failed(
                                "Cell call cancelled before start".into(),
                            ));
                        }
                        cells
                            .start(input, catalog, port, effect_cancel, steering)
                            .await
                    })
                })
                .titled(maka_agent_facts::display::Text::for_locales(|locale| {
                    maka_agent_facts::i18n::tool_title::run_script(locale).to_owned()
                }))
                .presented("maka.agent.Builtin@1/exec".into()))
            }
            "wait" => {
                let input = super::wait_input(input)?;
                let title = if input.terminate {
                    maka_agent_facts::display::Text::for_locales(|locale| {
                        maka_agent_facts::i18n::tool_title::stop_script(locale).to_owned()
                    })
                } else {
                    maka_agent_facts::display::Text::for_locales(|locale| {
                        maka_agent_facts::i18n::tool_title::wait_script(locale).to_owned()
                    })
                };
                Ok(PreparedEffect::new(move |effect_cancel| {
                    Box::pin(
                        async move { cells.observe(input, port, effect_cancel, steering).await },
                    )
                })
                .titled(title)
                .presented("maka.agent.Builtin@1/wait".into()))
            }
            _ => Err(ToolRejection::Unavailable),
        }
    }
    pub fn cancel(&self) {
        self.0.cancellation.cancel();
        for cell in self.0.live.lock().unwrap().values() {
            cell.cancel.cancel();
        }
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.cancellation.is_cancelled()
    }
    /// Physical interpreter liveness only; canonical existence always comes from the port.
    pub fn physical_changes(&self) -> watch::Receiver<()> {
        self.0.physical_changes.subscribe()
    }
    pub fn has_live(&self, cell: CellId) -> bool {
        self.0.starting.lock().unwrap().contains(&cell)
            || self
                .0
                .live
                .lock()
                .unwrap()
                .get(&cell)
                .is_some_and(|live| live.done.borrow().is_none())
    }
    pub fn is_idle(&self) -> bool {
        self.0.is_idle()
    }
    pub fn has_active_nested_tools(&self) -> bool {
        self.0
            .active_nested
            .load(std::sync::atomic::Ordering::Acquire)
            > 0
    }
    // Coordinator-scoped `active_nested` intentionally bails early without waiting
    // on an in-flight external nested tool; late completion wakes via `physical_changes()`.
    pub async fn join_local_teardown(&self) {
        self.cancel();
        {
            let _admission = self.0.admission.lock().await;
        }
        let mut changes = self.physical_changes();
        loop {
            changes.borrow_and_update();
            if self.is_idle() || self.has_active_nested_tools() {
                break;
            }
            if changes.changed().await.is_err() {
                break;
            }
        }
        if self.is_idle() && !self.has_active_nested_tools() {
            self.0.tasks.close();
            self.0.tasks.wait().await;
        }
    }
    pub async fn shutdown(&self) -> Result<(), ToolError> {
        self.cancel();
        let _admission = self.0.admission.lock().await;
        self.0.tasks.close();
        self.0.tasks.wait().await;
        let cells = std::mem::take(&mut *self.0.live.lock().unwrap());
        let failure = cells
            .values()
            .find_map(|cell| match &*cell.done.borrow() {
                Some(Err(
                    error @ (ToolError::CleanupUnconfirmed(_)
                    | ToolError::OperationCleanupUnconfirmed { .. }),
                )) => Some(error.clone()),
                _ => None,
            })
            .or_else(|| {
                cells.values().find_map(|cell| match &*cell.done.borrow() {
                    Some(Err(error)) => Some(error.clone()),
                    _ => None,
                })
            });
        drop(cells);
        self.0.displayed.lock().unwrap().clear();
        match failure {
            Some(error) => Err(cell_failure(error)),
            None => Ok(()),
        }
    }
    async fn start(
        &self,
        input: CodeInput,
        catalog: ToolCatalog,
        port: Arc<dyn CellPersistence>,
        cancellation: CancellationToken,
        steering: CancellationToken,
    ) -> Result<ToolSuccess, ToolError> {
        let admission = CellAdmission::new(input.code, port.owner(), port.now());
        let id = self
            .start_cell(&admission, catalog, port.clone(), cancellation.clone())
            .await?;
        let observed = self
            .observe_cell(
                id,
                Duration::from_millis(input.yield_time_ms),
                false,
                port,
                cancellation,
                steering,
            )
            .await?;
        tokio::task::spawn_blocking(move || {
            Self::project_observation(id, observed, input.max_output_tokens)
        })
        .await
        .map_err(persistence)
    }
    /// Retain this admission on uncertain acknowledgement. An existing canonical
    /// identity is observed, never permission to start its script a second time.
    pub async fn start_cell(
        &self,
        admission: &CellAdmission,
        catalog: ToolCatalog,
        port: Arc<dyn CellPersistence>,
        cancellation: CancellationToken,
    ) -> Result<CellId, ToolError> {
        let _admission = self.0.admission.lock().await;
        if self.0.cancellation.is_cancelled() || cancellation.is_cancelled() {
            return Err(ToolError::Failed("code owner is closed".into()));
        }
        let id = admission.id;
        self.0.starting.lock().unwrap().insert(id);
        let _starting = StartingCell {
            state: self.0.clone(),
            cell: id,
        };
        if port.owner()
            != match &admission.started.event {
                CellEvent::Started { owner, .. } => owner.clone(),
                _ => unreachable!(),
            }
        {
            return Err(ToolError::Failed(
                "Cell admission belongs to another owner".into(),
            ));
        }
        if let Some(original) = port.read(id).await? {
            if original.owner != port.owner() || original.source != admission.source.reference {
                return Err(ToolError::Persistence(
                    "Cell admission identity conflict".into(),
                ));
            }
            return Ok(id);
        }
        // Durable admission precedes every script instruction and child effect.
        port.append(
            vec![admission.started.clone()],
            vec![admission.source.clone()],
        )
        .await?;
        let source = String::from_utf8(admission.source.bytes.clone()).map_err(persistence)?;
        let nested_catalog = catalog.nested();
        let direct = super::DirectAliases::new(
            &self.0.executor,
            &nested_catalog,
            &catalog.direct_only().names(),
        );
        let catalog = nested_catalog;
        let metadata = catalog
            .definitions()
            .map(|d| ToolMetadata {
                name: self.0.executor.tool_identifier(&d.name),
                description: super::declaration_entry(d, self.0.executor.language()),
            })
            .collect();
        let context = CellContext::with_authorized_images(
            self.0.store.clone(),
            metadata,
            self.0.authorized_images.clone(),
        )
        .map_err(|e| ToolError::Persistence(e.message))?;
        let (done, receiver) = watch::channel(None);
        let live = Arc::new(Live {
            context: context.clone(),
            cancel: cancellation.child_token(),
            observer: tokio::sync::Mutex::new(()),
            done: receiver,
            output: Mutex::default(),
        });
        self.0.live.lock().unwrap().insert(id, live.clone());
        if self.0.cancellation.is_cancelled() {
            live.cancel.cancel();
        }
        let state = self.0.clone();
        let worker_port = port.clone();
        let worker_live = live.clone();
        self.0.tasks.spawn(async move {
            let work = std::panic::AssertUnwindSafe(run_cell(
                state.clone(),
                worker_live.clone(),
                id,
                source,
                catalog,
                direct,
                worker_port.clone(),
            ))
            .catch_unwind()
            .await;
            let result = match work {
                Ok(result) => result,
                Err(_) => Err(record_vm_uncertainty(
                    &worker_port,
                    id,
                    &worker_live,
                    "Cell worker panicked; VM cleanup requires original closure evidence".into(),
                )
                .await),
            };
            let complete = result.is_ok();
            done.send_replace(Some(result));
            if complete {
                state.live.lock().unwrap().remove(&id);
            }
            state.physical_changes.send_replace(());
        });
        Ok(id)
    }
    async fn observe(
        &self,
        input: WaitInput,
        port: Arc<dyn CellPersistence>,
        cancellation: CancellationToken,
        steering: CancellationToken,
    ) -> Result<ToolSuccess, ToolError> {
        let uuid = Uuid::parse_str(&input.cell_id)
            .map_err(|_| ToolError::Failed("invalid Cell identity".into()))?;
        let id = CellId::try_from(uuid).map_err(|e| ToolError::Failed(e.into()))?;
        let observed = self
            .observe_cell(
                id,
                Duration::from_millis(input.yield_time_ms),
                input.terminate,
                port,
                cancellation,
                steering,
            )
            .await?;
        tokio::task::spawn_blocking(move || {
            Self::project_observation(id, observed, input.max_tokens)
        })
        .await
        .map_err(persistence)
    }
    pub async fn observe_cell(
        &self,
        id: CellId,
        yield_time: Duration,
        terminate: bool,
        port: Arc<dyn CellPersistence>,
        cancellation: CancellationToken,
        steering: CancellationToken,
    ) -> Result<ObservedCell, ToolError> {
        // Absence in the live map has no historical meaning, including after restart.
        let mut canonical = port
            .read(id)
            .await
            .map_err(cell_failure)?
            .ok_or_else(|| ToolError::Failed("Cell was not recorded in this session".into()))?;
        let live = self.0.live.lock().unwrap().get(&id).cloned();
        let _observer = live
            .as_ref()
            .map(|live| {
                live.observer
                    .try_lock()
                    .map_err(|_| ToolError::Failed("Cell already has an observer".into()))
            })
            .transpose()?;
        let mut new_output = Vec::new();
        if let Some(live) = &live {
            if terminate {
                live.cancel.cancel();
            }
            let mut done = live.done.clone();
            if done.borrow().is_none() {
                tokio::select! {
                    _=cancellation.cancelled()=>return Err(ToolError::Failed("Cell observation cancelled".into())),
                    _=steering.cancelled(),if !terminate=>{},
                    _=done.changed()=>{},
                    _=live.context.yielded(),if !terminate=>{},
                    _=tokio::time::sleep(yield_time)=>{},
                }
            }
            // Worker failures fence Cell execution, not this control call's Host
            // operation. The Cell owner retains child and VM cleanup obligations.
            {
                let mut output = live.output.lock().unwrap();
                new_output = live.context.take_output();
                output.extend(new_output.iter().cloned());
            }
            canonical = port
                .read(id)
                .await
                .map_err(cell_failure)?
                .ok_or_else(|| ToolError::Persistence("admitted Cell disappeared".into()))?;
            if matches!(canonical.status, CellStatus::Running) {
                let finished = done.borrow().clone();
                match finished {
                    Some(Err(error)) => return Err(cell_failure(error)),
                    Some(Ok(())) => {
                        canonical = port
                            .read(id)
                            .await
                            .map_err(cell_failure)?
                            .ok_or_else(|| persistence("admitted Cell disappeared"))?;
                        if matches!(canonical.status, CellStatus::Running) {
                            return Err(persistence(
                                "Cell worker completed without a canonical terminal observation",
                            ));
                        }
                    }
                    None => {
                        if !live.cancel.is_cancelled()
                            && let Some(error) = live.context.failure()
                        {
                            return Err(cell_failure(error));
                        }
                    }
                }
            }
        }
        let evidence = match &canonical.status {
            CellStatus::Running => CellReplyState::Running,
            CellStatus::Completed { result, .. } => CellReplyState::Completed {
                result: result.clone(),
            },
            CellStatus::Interrupted { report } => CellReplyState::Interrupted {
                report: report.clone(),
            },
        };
        let (observation, prior_output) = match canonical.status {
            CellStatus::Running => (
                CellObservation::Running {
                    cell_id: id,
                    content: new_output,
                },
                Vec::new(),
            ),
            CellStatus::Completed { result, .. } => {
                let bytes = port.content(id, result).await.map_err(cell_failure)?;
                let completion = tokio::task::spawn_blocking(move || {
                    serde_json::from_slice::<CellObservation>(&bytes).map_err(persistence)
                })
                .await
                .map_err(persistence)??;
                self.0.live.lock().unwrap().remove(&id);
                (completion, Vec::new())
            }
            CellStatus::Interrupted { report } => {
                use maka_agent_facts::operation::{restore_result, result_reference};
                let bytes = port.content(id, report).await.map_err(cell_failure)?;
                self.0.live.lock().unwrap().remove(&id);
                let mut report: CellInterruption = tokio::task::spawn_blocking(move || {
                    serde_json::from_slice(&bytes).map_err(persistence)
                })
                .await
                .map_err(persistence)??;
                for reply in report
                    .children
                    .values_mut()
                    .filter_map(|child| child.reply.as_mut())
                {
                    if let Some(reference) = result_reference(reply).cloned() {
                        let bytes = port.content(id, reference).await.map_err(cell_failure)?;
                        let stored =
                            tokio::task::spawn_blocking(move || serde_json::from_slice(&bytes))
                                .await
                                .map_err(persistence)?
                                .map_err(persistence)?;
                        restore_result(reply, stored).map_err(persistence)?;
                    }
                }
                let prior_output = report
                    .prior_output
                    .as_ref()
                    .map_or_else(Vec::new, |prior| prior.content.clone());
                let report = tokio::task::spawn_blocking(move || serde_json::to_value(report))
                    .await
                    .map_err(persistence)?
                    .map_err(persistence)?;
                (
                    CellObservation::Interrupted {
                        cell_id: id,
                        report,
                    },
                    prior_output,
                )
            }
        };
        let display_from = match &observation {
            CellObservation::Running { content, .. } => {
                self.0
                    .displayed
                    .lock()
                    .unwrap()
                    .entry(id)
                    .or_default()
                    .shown += content.len();
                0
            }
            CellObservation::Completed { .. } | CellObservation::Interrupted { .. } => self
                .0
                .displayed
                .lock()
                .unwrap()
                .remove(&id)
                .map_or(0, |progress| {
                    let removed = progress
                        .omitted_indices
                        .iter()
                        .filter(|&&index| index < progress.shown)
                        .count();
                    progress.shown.saturating_sub(removed)
                }),
        };
        Ok(ObservedCell {
            state: evidence,
            observation,
            prior_output,
            display_from,
        })
    }
}
async fn run_cell(
    state: Arc<State>,
    live: Arc<Live>,
    id: CellId,
    source: String,
    catalog: ToolCatalog,
    direct: super::DirectAliases,
    port: Arc<dyn CellPersistence>,
) -> Result<(), ToolError> {
    let nested = Arc::new(Nested {
        state: state.clone(),
        port: port.clone(),
        cell: id,
        catalog,
        execution: state.execution.clone(),
        context: live.context.clone(),
        cell_cancel: live.cancel.clone(),
    });
    let prepared = match state
        .executor
        .prepare_module(source, nested, live.cancel.clone(), live.context.clone())
        .await
    {
        Ok(prepared) => prepared,
        Err(maka_code_runtime::CellAbort::VmCleanupUnconfirmed(message)) => {
            return Err(record_vm_uncertainty(&port, id, &live, message).await);
        }
        Err(error) => return record_closed_interruption(&port, id, error.to_string(), None).await,
    };
    let binding = prepared.binding().clone();
    let descriptor = match CellContent::json(&binding.descriptor) {
        Ok(descriptor) => descriptor,
        Err(error) => {
            if let Err(cleanup) = prepared.abort().await {
                return Err(record_vm_uncertainty(
                    &port,
                    id,
                    &live,
                    format!("{error}; prepared VM cleanup: {cleanup}"),
                )
                .await);
            }
            record_closed_interruption(&port, id, error.to_string(), None).await?;
            state.executor.release_binding(&binding);
            return Err(error);
        }
    };
    let change = CellChange::new(
        CellEvent::VmBound {
            cell: id,
            binding: CellVmBinding {
                runtime: binding.runtime.clone(),
                version: binding.version,
                descriptor: descriptor.reference.clone(),
            },
        },
        port.now(),
    );
    if let Err(error) = port.append(vec![change], vec![descriptor]).await {
        live.context.fail(error.clone());
        if let Err(cleanup) = prepared.abort().await {
            return Err(record_vm_uncertainty(
                &port,
                id,
                &live,
                format!("{error}; prepared VM cleanup: {cleanup}"),
            )
            .await);
        }
        record_closed_interruption(&port, id, error.to_string(), None).await?;
        state.executor.release_binding(&binding);
        return Err(error);
    }
    let run = prepared.execute_bound();
    tokio::pin!(run);
    let result = loop {
        tokio::select! {
            biased;
            _=live.context.notified()=>{
                if let Err(error)=publish_notifications(&live.context,id,&port).await {
                    live.context.fail(error.clone());
                    live.cancel.cancel();
                    if let Err(maka_code_runtime::CellAbort::VmCleanupUnconfirmed(message))=run.await {return Err(record_vm_uncertainty(&port,id,&live,format!("{error}; VM cleanup: {message}")).await);}
                    return Err(record_notification_failure(&state,&live,id,&port,&binding,error).await);
                }
            },
            result=&mut run=>break result,
        }
    };
    if let Err(maka_code_runtime::CellAbort::VmCleanupUnconfirmed(message)) = result {
        return Err(record_vm_uncertainty(&port, id, &live, message).await);
    }
    if let Err(error) = publish_notifications(&live.context, id, &port).await {
        return Err(record_notification_failure(&state, &live, id, &port, &binding, error).await);
    }
    let canonical = port
        .read(id)
        .await?
        .ok_or_else(|| ToolError::Persistence("Cell admission lost".into()))?;
    let result = if canonical.children.values().any(|child| !child.known())
        || canonical.blocks_effect_admission()
    {
        Err(maka_code_runtime::CellAbort::Tool(ToolError::OutcomeUnknown("Cell has unresolved original child effects; write tools are blocked until original receipt reconciliation".into())))
    } else {
        result
    };
    let output = {
        let mut pending = live.output.lock().unwrap();
        let mut output = std::mem::take(&mut *pending);
        output.extend(live.context.take_output());
        output
    };
    let result = result.map(|mut result| {
        direct.explain(&mut result);
        result
    });
    let published = match result {
        Ok(result @ CellResult::Success { .. }) => {
            let context = live.context.clone();
            let (event, contents, output) =
                tokio::task::spawn_blocking(move || -> Result<_, ToolError> {
                    let observation = CellObservation::Completed {
                        cell_id: id,
                        content: output,
                        result: serde_json::to_value(result).map_err(persistence)?,
                    };
                    let final_result = CellContent::json(&observation)?;
                    let CellObservation::Completed {
                        content: output, ..
                    } = observation
                    else {
                        unreachable!()
                    };
                    let draft = context
                        .take_draft()
                        .map_err(|e| ToolError::Persistence(e.message))?;
                    let mut values = BTreeMap::new();
                    let mut contents = vec![final_result.clone()];
                    for (key, bytes) in draft.values {
                        let blob = CellContent::new(bytes);
                        values.insert(key, blob.reference.clone());
                        contents.push(blob);
                    }
                    Ok((
                        CellEvent::Completed {
                            cell: id,
                            result: final_result.reference,
                            publication: SessionPublication {
                                values,
                                loaded_tools: draft.loaded_tools,
                            },
                        },
                        contents,
                        output,
                    ))
                })
                .await
                .map_err(persistence)??;
            let change = CellChange::new(event, port.now());
            // No publication here. Engine accepts this final result and its exact
            // draft in one Root transaction, including background completions.
            match port.append(vec![change], contents).await {
                Ok(()) => Ok(()),
                Err(ToolError::Failed(diagnostic)) => {
                    let mut omitted_indices = Vec::new();
                    let mut safe_output = Vec::with_capacity(output.len());
                    for (index, item) in output.into_iter().enumerate() {
                        if matches!(
                            item,
                            CellOutput::Image { .. }
                                | CellOutput::Audio { .. }
                                | CellOutput::Video { .. }
                        ) {
                            omitted_indices.push(index);
                        } else {
                            safe_output.push(item);
                        }
                    }
                    if !omitted_indices.is_empty() {
                        state
                            .displayed
                            .lock()
                            .unwrap()
                            .entry(id)
                            .or_default()
                            .omitted_indices = omitted_indices;
                    }
                    record_closed_interruption(
                        &port,
                        id,
                        diagnostic,
                        Some(CellPriorOutput {
                            content: safe_output,
                        }),
                    )
                    .await
                }
                Err(error) => Err(error),
            }
        }
        failed => {
            let content = tokio::task::spawn_blocking(move || -> Result<CellContent, ToolError> {
                let diagnostic = match failed {
                    Ok(result) => serde_json::to_value(result)
                        .map_err(persistence)?
                        .to_string(),
                    Err(error) => error.to_string(),
                };
                CellContent::json(&CellInterruption {
                    cell: id,
                    diagnostic,
                    children: canonical.children,
                    prior_output: Some(CellPriorOutput { content: output }),
                })
            })
            .await
            .map_err(persistence)??;
            port.append(
                vec![CellChange::new(
                    CellEvent::Interrupted {
                        cell: id,
                        report: content.reference.clone(),
                    },
                    port.now(),
                )],
                vec![content],
            )
            .await
        }
    };
    if published.is_ok() {
        state.executor.release_binding(&binding);
    }
    published
}
async fn record_vm_uncertainty(
    port: &Arc<dyn CellPersistence>,
    cell: CellId,
    live: &Live,
    message: String,
) -> ToolError {
    live.context
        .fail(ToolError::CleanupUnconfirmed(message.clone()));
    live.cancel.cancel();
    let observation = async {
        let original = port
            .read(cell)
            .await?
            .ok_or_else(|| persistence("Cell admission lost during VM cleanup observation"))?;
        let event = CellEvent::VmCleanupUnconfirmed {
            cell,
            binding: original.vm,
            diagnostic: message.clone(),
        };
        port.append(vec![CellChange::new(event, port.now())], vec![])
            .await
    }
    .await;
    ToolError::CleanupUnconfirmed(match observation {
        Ok(()) => message,
        Err(error) => format!("{message}; VM uncertainty persistence: {error}"),
    })
}
// The original VM result has already confirmed teardown, independently of this metadata failure.
async fn record_notification_failure(
    state: &State,
    live: &Live,
    cell: CellId,
    port: &Arc<dyn CellPersistence>,
    binding: &maka_code_runtime::VmBinding,
    error: ToolError,
) -> ToolError {
    live.context.fail(error.clone());
    let content = {
        let mut pending = live.output.lock().unwrap();
        let mut output = std::mem::take(&mut *pending);
        output.extend(live.context.take_output());
        output
    };
    match record_closed_interruption(
        port,
        cell,
        error.to_string(),
        Some(CellPriorOutput { content }),
    )
    .await
    {
        Ok(()) => {
            state.executor.release_binding(binding);
            error
        }
        Err(report) => ToolError::Persistence(format!(
            "{error}; recording closed VM interruption: {report}"
        )),
    }
}
async fn record_closed_interruption(
    port: &Arc<dyn CellPersistence>,
    cell: CellId,
    diagnostic: String,
    prior_output: Option<CellPriorOutput>,
) -> Result<(), ToolError> {
    let original = port
        .read(cell)
        .await?
        .ok_or_else(|| persistence("Cell admission lost before VM start"))?;
    if !matches!(original.status, CellStatus::Running) {
        return Ok(());
    }
    let content = tokio::task::spawn_blocking(move || {
        CellContent::json(&CellInterruption {
            cell,
            diagnostic,
            children: original.children,
            prior_output,
        })
    })
    .await
    .map_err(persistence)??;
    port.append(
        vec![CellChange::new(
            CellEvent::Interrupted {
                cell,
                report: content.reference.clone(),
            },
            port.now(),
        )],
        vec![content],
    )
    .await
}
async fn publish_notifications(
    context: &CellContext,
    cell: CellId,
    port: &Arc<dyn CellPersistence>,
) -> Result<(), ToolError> {
    for text in context.take_notifications() {
        if matches!(port.owner(), CellOwner::External { .. }) {
            context.emit_precharged(CellOutput::Text { text });
            continue;
        }
        let content = tokio::task::spawn_blocking(move || {
            CellContent::json(&CellNotification {
                schema_version: CELL_NOTIFICATION_SCHEMA_VERSION,
                body: CellNotificationBody::Text { text },
            })
        })
        .await
        .map_err(persistence)??;
        let id = FactId::new();
        let change = CellChange::new(
            CellEvent::NotificationQueued {
                cell,
                notification: id,
                content: content.reference.clone(),
            },
            port.now(),
        );
        port.append(vec![change], vec![content]).await?;
    }
    Ok(())
}
struct Nested {
    state: Arc<State>,
    port: Arc<dyn CellPersistence>,
    cell: CellId,
    catalog: ToolCatalog,
    execution: Arc<tokio::sync::RwLock<()>>,
    context: CellContext,
    cell_cancel: CancellationToken,
}
impl ToolExecutor for Nested {
    fn names(&self) -> Vec<String> {
        self.catalog.names()
    }
    fn invoke(&self, name: String, input: Value, cancel: CancellationToken) -> ToolFuture {
        let state = self.state.clone();
        let port = self.port.clone();
        let cell = self.cell;
        let catalog = self.catalog.clone();
        let gate = self.execution.clone();
        let context = self.context.clone();
        let cell_cancel = self.cell_cancel.clone();
        let parallel = catalog.semantics(&name) == Ok(crate::ToolSemantics::Parallel);
        Box::pin(async move {
            if cancel.is_cancelled() || cell_cancel.is_cancelled() {
                return Err(ToolError::Failed(
                    "cell cancelled before tool dispatch".into(),
                ));
            }
            let _gate = if parallel {
                futures_util::future::Either::Left(gate.read_owned().await)
            } else {
                futures_util::future::Either::Right(gate.write_owned().await)
            };
            if cancel.is_cancelled() || cell_cancel.is_cancelled() {
                return Err(ToolError::Failed(
                    "cell cancelled before tool dispatch".into(),
                ));
            }
            if let Some(error) = context.failure() {
                cell_cancel.cancel();
                return Err(error);
            }
            let _active = ActiveNested::enter(&state);
            let result = port
                .invoke(cell, Uuid::new_v4(), name.clone(), input, catalog, cancel)
                .await;
            if let Err(
                error @ (ToolError::Persistence(_)
                | ToolError::CleanupUnconfirmed(_)
                | ToolError::OutcomeUnknown(_)
                | ToolError::OperationUnknown { .. }
                | ToolError::OperationCleanupUnconfirmed { .. }),
            ) = &result
            {
                context.fail(error.clone());
                cell_cancel.cancel();
            }
            let returned = result?;
            let value = returned.into_cell_value(&context)?;
            context
                .stage_loaded(std::collections::BTreeSet::from([name]))
                .map_err(|_| {
                    cell_cancel.cancel();
                    context
                        .failure()
                        .expect("loaded draft failure remains fatal")
                })?;
            Ok(value)
        })
    }
}
fn persistence(error: impl std::fmt::Display) -> ToolError {
    ToolError::Persistence(error.to_string())
}
fn cell_failure(error: ToolError) -> ToolError {
    match error {
        ToolError::OperationUnknown { message, .. } => ToolError::OutcomeUnknown(message),
        ToolError::OperationCleanupUnconfirmed { message, .. } => {
            ToolError::CleanupUnconfirmed(message)
        }
        error @ (ToolError::Persistence(_)
        | ToolError::OutcomeUnknown(_)
        | ToolError::CleanupUnconfirmed(_)) => error,
        error => ToolError::OutcomeUnknown(error.to_string()),
    }
}
impl CodeCells {
    pub fn project_observation(
        cell: CellId,
        observed: ObservedCell,
        max_tokens: usize,
    ) -> ToolSuccess {
        let ObservedCell {
            state,
            observation,
            prior_output,
            display_from,
        } = observed;
        let is_error = matches!(state, CellReplyState::Interrupted { .. });
        let raw = serde_json::to_value(&observation).expect("typed Cell observation");
        #[derive(serde::Serialize)]
        #[serde(untagged)]
        enum Summary<'a> {
            Running {
                state: &'static str,
                cell_id: CellId,
            },
            Completed {
                state: &'static str,
                cell_id: CellId,
                result: Value,
            },
            Interrupted {
                state: &'static str,
                cell_id: CellId,
                diagnostic: &'a Value,
                heap: &'static str,
                bindings: &'static str,
            },
        }
        let (content, summary) = match observation {
            CellObservation::Running { cell_id, content } => (
                content,
                serde_json::to_string(&Summary::Running {
                    state: CellReplyState::RUNNING,
                    cell_id,
                })
                .expect("typed Cell summary"),
            ),
            CellObservation::Completed {
                cell_id,
                content,
                result,
            } => (
                content,
                serde_json::to_string(&Summary::Completed {
                    state: CellReplyState::COMPLETED,
                    cell_id,
                    result,
                })
                .expect("typed Cell summary"),
            ),
            CellObservation::Interrupted { cell_id, report } => (
                prior_output,
                serde_json::to_string(&Summary::Interrupted {
                    state: CellReplyState::INTERRUPTED,
                    cell_id,
                    diagnostic: &report["diagnostic"],
                    heap: "expired",
                    bindings: "invalid",
                })
                .expect("typed Cell summary"),
            ),
        };
        let mut parts = vec![ToolContent::Text(summary)];
        for output in content.into_iter().skip(display_from) {
            parts.push(match output {
                CellOutput::Text { text } => ToolContent::Text(text),
                CellOutput::Image { image } => ToolContent::Image(image),
                CellOutput::Audio { audio } => ToolContent::Audio(audio),
                CellOutput::Video { video } => ToolContent::Video(video),
                CellOutput::Media { content, detail } => project_cell_media(content, detail),
            });
        }
        ToolSuccess::content(
            ToolOutput::Cell(Box::new(CellReply {
                cell,
                state,
                observation: raw,
            })),
            parts,
        )
        .with_display_budget_chars(maka_agent_facts::archive::effective_cell_display_chars(
            max_tokens,
        ))
        .reporting_error(is_error)
    }
}

fn project_cell_media(
    content: maka_agent_facts::capability::ContentBlock,
    detail: Option<maka_agent_facts::tool_output::ImageDetail>,
) -> ToolContent {
    use maka_agent_facts::{
        attachment::normalize_media_mime,
        capability::ContentBlock,
        tool_output::{
            decode_strict_base64, omitted_cell_media_notice, validate_audio_base64,
            validate_image_base64, validate_video_base64,
        },
    };
    match content {
        ContentBlock::Image { data, mime_type } => match validate_image_base64(&data, &mime_type) {
            Ok((normalized_mime, _)) => ToolContent::Media {
                content: ContentBlock::Image {
                    data,
                    mime_type: normalized_mime,
                },
                detail,
            },
            Err(reason) => {
                ToolContent::Text(omitted_cell_media_notice("image", Some(&mime_type), reason))
            }
        },
        ContentBlock::Audio { data, mime_type } => match validate_audio_base64(&data, &mime_type) {
            Ok((normalized_mime, _)) => ToolContent::Media {
                content: ContentBlock::Audio {
                    data,
                    mime_type: normalized_mime,
                },
                detail: None,
            },
            Err(reason) => {
                ToolContent::Text(omitted_cell_media_notice("audio", Some(&mime_type), reason))
            }
        },
        ContentBlock::Resource {
            uri,
            mime_type: Some(mime),
            text,
            blob: Some(data),
        } => {
            let normalized = normalize_media_mime(&mime);
            let validated = if normalized.starts_with("audio/") {
                validate_audio_base64(&data, &normalized).map(|(mime, _)| mime)
            } else if normalized.starts_with("video/") {
                validate_video_base64(&data, &normalized).map(|(mime, _)| mime)
            } else if normalized.starts_with("image/") {
                validate_image_base64(&data, &normalized).map(|(mime, _)| mime)
            } else {
                decode_strict_base64(&data).map(|_| mime.clone())
            };
            match validated {
                Ok(mime_type) => ToolContent::Media {
                    content: ContentBlock::Resource {
                        uri,
                        mime_type: Some(mime_type),
                        text,
                        blob: Some(data),
                    },
                    detail,
                },
                Err(reason) => {
                    ToolContent::Text(omitted_cell_media_notice("resource", Some(&mime), reason))
                }
            }
        }
        ContentBlock::Resource {
            uri,
            mime_type: None,
            text,
            blob: Some(data),
        } => match decode_strict_base64(&data) {
            Ok(_) => ToolContent::Media {
                content: ContentBlock::Resource {
                    uri,
                    mime_type: None,
                    text,
                    blob: Some(data),
                },
                detail,
            },
            Err(reason) => ToolContent::Text(omitted_cell_media_notice("resource", None, reason)),
        },
        other => ToolContent::Media {
            content: other,
            detail,
        },
    }
}

#[cfg(test)]
mod frame_tests {
    use super::*;
    use maka_agent_facts::attachment::StorageRef;
    use maka_plugin_core::{
        composition::InstanceId,
        contract::Transport,
        deployment::DeploymentRef,
        operation::{
            OperationCleanup, OperationOutcome, OperationResult, Receipt, RecoveryContract,
            RecoveryProtocol, RecoveryRef,
        },
    };

    fn reply(value: Value) -> Box<OperationReply> {
        Box::new(OperationReply {
            reference: RecoveryRef {
                source: DeploymentRef {
                    state_domain: "a".repeat(64),
                    deployment: Uuid::new_v4(),
                    revision: 1,
                },
                namespace: InstanceId(vec![Uuid::new_v4()]),
                export: "computer".into(),
                method: "desktop".into(),
                operation: Uuid::new_v4(),
                fingerprint: format!("sha256-{}", "b".repeat(64)),
                contract: RecoveryContract {
                    name: "maka.workspace.Computer".into(),
                    version: 1,
                    transport: Transport::Remote,
                    digest: format!("sha256-{}", "c".repeat(64)),
                },
                recovery: RecoveryProtocol::JournalV1,
            },
            receipt: Receipt::Recorded {
                outcome: OperationOutcome::Returned {
                    result: OperationResult::Success { value },
                },
                cleanup: OperationCleanup::Confirmed,
            },
        })
    }

    #[test]
    fn only_computer_frames_emit_and_keep_the_script_value() {
        let context = CellContext::new(CellStore::temporary().unwrap(), vec![]).unwrap();
        let image = ImageOutput {
            detail: None,
            mime_type: "image/png".into(),
            reference: StorageRef::SessionFile {
                session_id: "s".into(),
                relative_path: "frame.png".into(),
            },
        };
        let value = serde_json::json!({"frame": {"width": 2, "height": 3, "image": image}});
        for manual in [
            ChildToolOutput::from(ToolOutput::Image(image.clone())),
            ChildToolOutput {
                output: ToolOutput::Json(value.clone()),
                images: vec![image.clone()],
            },
            ChildToolOutput {
                output: ToolOutput::Operation(reply(serde_json::json!({"executed":1}))),
                images: vec![image.clone()],
            },
            ChildToolOutput::from(ToolOutput::Operation(reply(value.clone()))),
        ] {
            manual.into_cell_value(&context).unwrap();
        }
        assert!(context.take_output().is_empty());
        let context = CellContext::new(CellStore::temporary().unwrap(), vec![]).unwrap();
        let mut different = image.clone();
        different.mime_type = "image/jpeg".into();
        let mismatch = ChildToolOutput::computer_frame(reply(value.clone()), different);
        assert!(matches!(
            mismatch.into_cell_value(&context),
            Err(ToolError::Failed(_))
        ));
        let frame = ChildToolOutput::computer_frame(reply(value.clone()), image.clone());
        assert_eq!(frame.clone().into_cell_value(&context).unwrap(), value);
        assert!(
            matches!(context.take_output().as_slice(), [CellOutput::Image { image: emitted }] if emitted == &image)
        );
        context.set_max_output_bytes(0);
        assert!(matches!(
            frame.into_cell_value(&context),
            Err(ToolError::Failed(_))
        ));
    }

    #[test]
    fn project_observation_degrades_invalid_media_per_block_without_dropping_valid_parts() {
        use maka_agent_facts::{
            capability::ContentBlock,
            durable::{ExecutionIdentity, RunId},
            tool_output::{DurableToolProjection, ProjectionPart},
        };

        const VALID_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let cell_id = CellId::new();
        let observed = ObservedCell {
            state: CellReplyState::Completed {
                result: ContentRef {
                    digest: format!("sha256:{}", "0".repeat(64)),
                    bytes: 0,
                },
            },
            observation: CellObservation::Completed {
                cell_id,
                content: vec![
                    CellOutput::Text {
                        text: "keep-me".into(),
                    },
                    CellOutput::Media {
                        content: ContentBlock::Image {
                            data: String::new(),
                            mime_type: "image/jpeg".into(),
                        },
                        detail: None,
                    },
                    CellOutput::Media {
                        content: ContentBlock::Image {
                            data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAAB".into(),
                            mime_type: "image/png".into(),
                        },
                        detail: None,
                    },
                    CellOutput::Media {
                        content: ContentBlock::Audio {
                            data: VALID_PNG_B64.into(),
                            mime_type: "audio/wav".into(),
                        },
                        detail: None,
                    },
                    CellOutput::Media {
                        content: ContentBlock::Image {
                            data: VALID_PNG_B64.into(),
                            mime_type: "image/png".into(),
                        },
                        detail: None,
                    },
                ],
                result: serde_json::json!({"ok": true}),
            },
            prior_output: Vec::new(),
            display_from: 0,
        };

        let success = CodeCells::project_observation(cell_id, observed, 10_000);
        let durable = success
            .into_durable(
                "evt-1",
                std::time::SystemTime::UNIX_EPOCH,
                &ExecutionIdentity {
                    session_id: "sess-cell".into(),
                    turn_id: "turn-1".into(),
                    run_id: RunId::new(),
                },
            )
            .expect("cell projection must succeed");

        let DurableToolProjection::Content { parts } = durable.projection else {
            panic!("expected Content projection, got {:?}", durable.projection);
        };
        assert_eq!(durable.artifacts.len(), 1);
        assert!(parts.iter().any(|part| matches!(
            part,
            ProjectionPart::Text { text } if text == "keep-me"
        )));
        assert!(parts.iter().any(|part| matches!(
            part,
            ProjectionPart::Text { text } if text.contains("Omitted invalid cell image (image/jpeg)")
        )));
        assert!(parts.iter().any(|part| matches!(
            part,
            ProjectionPart::Text { text } if text.contains("Omitted invalid cell image (image/png)")
        )));
        assert!(parts.iter().any(|part| matches!(
            part,
            ProjectionPart::Text { text } if text.contains("Omitted invalid cell audio (audio/wav)")
        )));
        assert!(parts.iter().any(|part| matches!(
            part,
            ProjectionPart::Artifact { image } if image.mime_type == "image/png"
        )));
    }
}
