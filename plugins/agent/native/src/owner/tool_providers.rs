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

//! Dynamic Agent tool discovery and per-run execution for bound
//! `maka.agent.ToolProvider` plugin instances (JS Host or Native Rust).

use super::access::RunAccess;
use maka_agent_api::tool_provider::{
    CallToolInput, CallToolOutput, IMPORT, ListToolsInput, ListToolsOutput,
};
use maka_agent_authority::permissions::Access;
use maka_agent_facts::{
    capability::ContentBlock,
    tool_call::ToolRejection,
    tool_output::{DurableToolProjection, ToolContent, ToolOutput, ToolSuccess},
    tools::{
        PreparationFuture, PreparedEffect, ToolCallContext, ToolDefinition, ToolError, ToolHandler,
        ToolNesting, ToolPreparer, ToolRegistration, ToolSemantics,
    },
};
use maka_host_runtime::application::{
    Attachments, Binding, NativeRequest, NativeServices, SettlingTarget,
};
use maka_plugin_core::operation::{OperationOutcome, OperationReply, OperationResult, Receipt};
use maka_tool_catalog::input::Projection;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use uuid::Uuid;

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);
const DISCOVERY_FINISH_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone)]
struct ProviderBinding {
    provider_identity: String,
    binding: Binding,
    tool_name: String,
    definition: ToolDefinition,
    nesting: ToolNesting,
    semantics: ToolSemantics,
    input_projection: Projection,
    presentation: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ProviderOrderKey {
    instance: String,
    export: String,
    deployment: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProviderEpochKey {
    identity: String,
    registration_epoch: Uuid,
    execution_basis: String,
}

#[derive(Clone)]
struct DiscoveredTool {
    registration: ToolRegistration,
    binding: ProviderBinding,
}

#[derive(Clone)]
struct DiscoveredProvider {
    order: ProviderOrderKey,
    epoch: ProviderEpochKey,
    tools: Vec<DiscoveredTool>,
}

pub(crate) struct Snapshot {
    pub(crate) declarations: crate::tools::Declarations,
    pub(crate) registrations: Vec<ToolRegistration>,
    pub(crate) definitions: Vec<ToolDefinition>,
    pub(crate) internal_bindings: BTreeMap<String, Option<String>>,
    bindings: BTreeMap<String, ProviderBinding>,
}

impl Snapshot {
    pub(crate) fn is_empty(&self) -> bool {
        self.registrations.is_empty()
    }

    fn empty() -> Self {
        Self {
            declarations: crate::tools::Declarations::from_catalog(
                maka_tools::ToolCatalog::new(std::iter::empty()).expect("empty tool catalog"),
            ),
            registrations: Vec::new(),
            definitions: Vec::new(),
            internal_bindings: BTreeMap::new(),
            bindings: BTreeMap::new(),
        }
    }
}

struct ReadyOnDrop(tokio::sync::watch::Sender<bool>);
impl Drop for ReadyOnDrop {
    fn drop(&mut self) {
        self.0.send_replace(true);
    }
}

pub(crate) struct Registry {
    services: NativeServices,
    snapshot: RwLock<Arc<Snapshot>>,
    initial_ready: tokio::sync::watch::Receiver<bool>,
    stop: CancellationToken,
}

impl Registry {
    pub(crate) fn start(
        services: NativeServices,
        base_tools: &crate::tools::Declarations,
        workers: &TaskTracker,
        stop: CancellationToken,
    ) -> Arc<Self> {
        Self::start_with_timeout(services, base_tools, workers, stop, DISCOVERY_TIMEOUT)
    }

    fn start_with_timeout(
        services: NativeServices,
        base_tools: &crate::tools::Declarations,
        workers: &TaskTracker,
        stop: CancellationToken,
        timeout: Duration,
    ) -> Arc<Self> {
        let base_tool_names: Arc<BTreeSet<String>> =
            Arc::new(base_tools.as_catalog().names().into_iter().collect());
        let mut watch = services.watch_dynamic_imports();
        let initial_snapshot = watch.borrow_and_update().clone();
        let initial_bindings = initial_snapshot.bindings(IMPORT).to_vec();
        let initial_settling = initial_snapshot.is_settling(IMPORT);
        let already_ready = initial_bindings.is_empty() && !initial_settling;
        let (ready_tx, initial_ready) = tokio::sync::watch::channel(already_ready);
        let registry = Arc::new(Self {
            services: services.clone(),
            snapshot: RwLock::new(Arc::new(Snapshot::empty())),
            initial_ready,
            stop: stop.clone(),
        });
        let watch_registry = registry.clone();
        let watch_services = services;
        let watch_base_names = base_tool_names;
        let watch_stop = stop;
        workers.spawn(async move {
            let ready_guard = ReadyOnDrop(ready_tx);
            let initial_deadline = tokio::time::Instant::now() + timeout;
            let mut discovered: BTreeMap<String, DiscoveredProvider> = BTreeMap::new();
            let mut pending_bindings = Some(initial_bindings);
            loop {
                if watch_stop.is_cancelled() {
                    break;
                }
                let current_bindings = match pending_bindings.take() {
                    Some(bindings) => bindings,
                    None => watch.borrow_and_update().bindings(IMPORT).to_vec(),
                };
                let (removed_any, to_discover) = prune_and_diff(&mut discovered, &current_bindings);
                if removed_any {
                    watch_registry.publish(&discovered, &watch_base_names);
                }
                if !to_discover.is_empty() {
                    let in_flight = std::sync::Mutex::new(
                        to_discover
                            .iter()
                            .map(|(_, epoch, _)| epoch.identity.clone())
                            .collect::<BTreeSet<String>>(),
                    );
                    let discover_fut = discover_providers(
                        &watch_services,
                        &watch_stop,
                        timeout,
                        &mut discovered,
                        to_discover,
                        &in_flight,
                    );
                    let terminated = if *ready_guard.0.borrow() {
                        discover_fut.await
                    } else {
                        tokio::pin!(discover_fut);
                        tokio::select! {
                            biased;
                            terminated = &mut discover_fut => terminated,
                            _ = tokio::time::sleep_until(initial_deadline) => {
                                let pending_providers: Vec<String> = in_flight
                                    .lock()
                                    .expect("in-flight tool providers lock")
                                    .iter()
                                    .cloned()
                                    .collect();
                                let settling_targets =
                                    format_settling_targets(watch.borrow().settling_targets(IMPORT));
                                tracing::warn!(
                                    target: "maka_agent_native::tool_providers",
                                    timeout_ms = timeout.as_millis() as u64,
                                    phase = "discovery",
                                    pending_providers = ?pending_providers,
                                    settling_targets = ?settling_targets,
                                    "dynamic tool provider initial readiness timed out; releasing startup barrier"
                                );
                                ready_guard.0.send_replace(true);
                                discover_fut.await
                            }
                        }
                    };
                    if terminated || watch_stop.is_cancelled() {
                        break;
                    }
                    let latest_bindings = watch.borrow().bindings(IMPORT).to_vec();
                    let (_, _) = prune_and_diff(&mut discovered, &latest_bindings);
                    watch_registry.publish(&discovered, &watch_base_names);
                }
                if !*ready_guard.0.borrow() {
                    let latest_snapshot = watch.borrow_and_update().clone();
                    let latest_bindings = latest_snapshot.bindings(IMPORT).to_vec();
                    let still_settling = latest_snapshot.is_settling(IMPORT);
                    let (removed_any, remaining) =
                        prune_and_diff(&mut discovered, &latest_bindings);
                    if removed_any {
                        watch_registry.publish(&discovered, &watch_base_names);
                    }
                    if !remaining.is_empty() {
                        pending_bindings = Some(latest_bindings);
                        continue;
                    }
                    if !still_settling {
                        ready_guard.0.send_replace(true);
                    } else if tokio::time::Instant::now() >= initial_deadline {
                        let settling_targets =
                            format_settling_targets(latest_snapshot.settling_targets(IMPORT));
                        tracing::warn!(
                            target: "maka_agent_native::tool_providers",
                            timeout_ms = timeout.as_millis() as u64,
                            phase = "settling",
                            pending_providers = ?Vec::<String>::new(),
                            settling_targets = ?settling_targets,
                            "dynamic tool provider initial readiness timed out; releasing startup barrier"
                        );
                        ready_guard.0.send_replace(true);
                    }
                }
                let wait_settling = !*ready_guard.0.borrow();
                tokio::select! {
                    _ = watch_stop.cancelled() => break,
                    changed = watch.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                    _ = tokio::time::sleep_until(initial_deadline), if wait_settling => {
                        let settling_targets =
                            format_settling_targets(watch.borrow().settling_targets(IMPORT));
                        tracing::warn!(
                            target: "maka_agent_native::tool_providers",
                            timeout_ms = timeout.as_millis() as u64,
                            phase = "settling",
                            pending_providers = ?Vec::<String>::new(),
                            settling_targets = ?settling_targets,
                            "dynamic tool provider initial readiness timed out; releasing startup barrier"
                        );
                        ready_guard.0.send_replace(true);
                    }
                }
            }
        });
        registry
    }

    pub(crate) async fn wait_initial_ready(&self) {
        if *self.initial_ready.borrow() || self.stop.is_cancelled() {
            return;
        }
        let mut ready = self.initial_ready.clone();
        while !*ready.borrow_and_update() {
            tokio::select! {
                _ = self.stop.cancelled() => return,
                changed = ready.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
            }
        }
    }

    pub(crate) fn snapshot(&self) -> Arc<Snapshot> {
        self.snapshot
            .read()
            .expect("tool providers snapshot lock")
            .clone()
    }

    pub(crate) fn contains(&self, name: &str) -> bool {
        self.snapshot
            .read()
            .expect("tool providers snapshot lock")
            .bindings
            .contains_key(name)
    }

    fn publish(
        &self,
        discovered: &BTreeMap<String, DiscoveredProvider>,
        base_tool_names: &BTreeSet<String>,
    ) {
        let mut ordered: Vec<&DiscoveredProvider> = discovered.values().collect();
        ordered.sort_by(|left, right| left.order.cmp(&right.order));
        let mut declarations = crate::tools::Declarations::from_catalog(
            maka_tools::ToolCatalog::new(std::iter::empty()).expect("empty tool catalog"),
        );
        let mut registrations = Vec::new();
        let mut definitions = Vec::new();
        let mut internal_bindings = BTreeMap::new();
        let mut bindings = BTreeMap::new();
        for provider in ordered {
            for tool in &provider.tools {
                let name = &tool.binding.tool_name;
                if base_tool_names.contains(name) || bindings.contains_key(name) {
                    tracing::warn!(
                        target: "maka_agent_native::tool_providers",
                        provider = %provider.epoch.identity,
                        tool = %name,
                        "skipping colliding plugin tool"
                    );
                    continue;
                }
                match declarations
                    .clone()
                    .with_additional(std::iter::once(tool.registration.clone()))
                {
                    Ok(next) => {
                        declarations = next;
                        registrations.push(tool.registration.clone());
                        definitions.push(tool.binding.definition.clone());
                        internal_bindings
                            .insert(name.clone(), Some(tool.binding.provider_identity.clone()));
                        bindings.insert(name.clone(), tool.binding.clone());
                    }
                    Err(error) => {
                        tracing::warn!(
                            target: "maka_agent_native::tool_providers",
                            provider = %provider.epoch.identity,
                            tool = %name,
                            %error,
                            "skipping invalid plugin tool"
                        );
                    }
                }
            }
        }
        let next = Arc::new(Snapshot {
            declarations,
            registrations,
            definitions,
            internal_bindings,
            bindings,
        });
        *self.snapshot.write().expect("tool providers snapshot lock") = next;
    }

    fn select_bindings_for_run<'a>(
        snapshot: &'a Snapshot,
        selected_bindings: &BTreeMap<String, Option<String>>,
        tools: &maka_tools::ToolCatalog,
    ) -> Vec<&'a ProviderBinding> {
        snapshot
            .bindings
            .values()
            .filter(|binding| {
                !tools.contains(&binding.tool_name)
                    && selected_bindings.get(&binding.tool_name)
                        == Some(&Some(binding.provider_identity.clone()))
                    && snapshot
                        .declarations
                        .as_catalog()
                        .contains(&binding.tool_name)
            })
            .collect()
    }

    pub(super) fn for_run(
        self: &Arc<Self>,
        access: Arc<RunAccess>,
        selected_bindings: &BTreeMap<String, Option<String>>,
        tools: maka_tools::ToolCatalog,
    ) -> Result<maka_tools::ToolCatalog, String> {
        let snapshot = self.snapshot();
        let handlers: Vec<_> = Self::select_bindings_for_run(&snapshot, selected_bindings, &tools)
            .into_iter()
            .map(|binding| {
                (
                    binding.tool_name.clone(),
                    ToolHandler::Prepared(Arc::new(RunProviderTool {
                        frozen: binding.clone(),
                        registry: self.clone(),
                        access: access.clone(),
                    })),
                )
            })
            .collect();
        if handlers.is_empty() {
            return Ok(tools);
        }
        tools
            .with_rebound_from(snapshot.declarations.as_catalog(), handlers)
            .map_err(|error| error.to_string())
    }
}

fn require_compatible_floor(floor: &maka_sandbox::Sandbox) -> Result<(), &'static str> {
    if crate::mcp::floor_allows_mcp(floor) {
        Ok(())
    } else {
        Err(
            "IsolationUnavailable: this plugin tool provider cannot prove compatibility with the Run's sandbox floor",
        )
    }
}

struct RunProviderTool {
    frozen: ProviderBinding,
    registry: Arc<Registry>,
    access: Arc<RunAccess>,
}

impl ToolPreparer for RunProviderTool {
    fn names(&self) -> Vec<String> {
        vec![self.frozen.tool_name.clone()]
    }

    fn prepare(
        &self,
        name: String,
        input: Value,
        context: ToolCallContext,
        cancellation: CancellationToken,
    ) -> PreparationFuture {
        let frozen = self.frozen.clone();
        let registry = self.registry.clone();
        let access = self.access.clone();
        Box::pin(async move {
            access.target_for_context(&context).await.map_err(|error| {
                ToolRejection::PreparationFailed {
                    message: error.to_string(),
                }
            })?;
            if name != frozen.tool_name {
                return Err(ToolRejection::Unavailable);
            }
            if cancellation.is_cancelled() {
                return Err(ToolRejection::Cancelled);
            }
            let floor = access
                .sandbox_floor(&context.call.origin)
                .await
                .map_err(|error| ToolRejection::PreparationFailed {
                    message: error.to_string(),
                })?;
            require_compatible_floor(&floor).map_err(|message| ToolRejection::PolicyDenied {
                message: message.into(),
            })?;
            let live_binding = {
                let snapshot = registry.snapshot();
                let Some(current) = snapshot.bindings.get(&frozen.tool_name) else {
                    return Err(ToolRejection::Unavailable);
                };
                if !compatible_provider_binding(&frozen, current) {
                    return Err(ToolRejection::Unavailable);
                }
                current.clone()
            };
            let input = live_binding.input_projection.decode(input)?;
            let live = access.live_configuration().await.map_err(|error| {
                ToolRejection::PreparationFailed {
                    message: error.to_string(),
                }
            })?;
            if !crate::mcp::permitted(&live, &name) {
                return Err(ToolRejection::PolicyDenied {
                    message: "plugin tool is outside the current session permissions".into(),
                });
            }
            let presentation = live_binding.presentation.clone();
            let prepared = PreparedEffect::new(move |cancel| {
                Box::pin(async move {
                    access.target_for_context(&context).await?;
                    let floor = access.sandbox_floor(&context.call.origin).await?;
                    require_compatible_floor(&floor)
                        .map_err(|message| ToolError::Failed(message.into()))?;
                    let live = access.live_configuration().await?;
                    if !crate::mcp::permitted(&live, &name) {
                        return Err(ToolError::Failed(
                            "plugin tool permissions changed before dispatch".into(),
                        ));
                    }
                    let target_binding = {
                        let snapshot = registry.snapshot();
                        let Some(current) = snapshot.bindings.get(&frozen.tool_name) else {
                            return Err(ToolError::Failed(
                                "plugin tool provider is unavailable".into(),
                            ));
                        };
                        if !compatible_provider_binding(&frozen, current) {
                            return Err(ToolError::Failed(
                                "plugin tool contract changed before dispatch".into(),
                            ));
                        }
                        current.binding.clone()
                    };
                    let session_id = context.execution.session_id.clone();
                    let workspace_path = Some(live.workspace.path.clone());
                    let operation =
                        crate::tools::operation_uuid(&context.execution, &context.operation_id);
                    let request = registry
                        .services
                        .request_with_work(
                            maka_capabilities::call::Identity::Agent {
                                execution: context.execution,
                                operation_id: Some(context.operation_id),
                            },
                            cancel,
                            access.custody().clone(),
                        )
                        .map_err(ToolError::Failed)?
                        .with_sandbox_floor(&floor)
                        .map_err(ToolError::Failed)?;
                    dispatch_call(
                        request,
                        target_binding,
                        CallToolInput {
                            name,
                            arguments: input,
                            session_id,
                            workspace_path,
                        },
                        operation,
                    )
                    .await
                })
            });
            Ok(match presentation {
                Some(key) => prepared.presented(key),
                None => prepared,
            })
        })
    }
}
async fn dispatch_call(
    request: NativeRequest,
    binding: Binding,
    call_input: CallToolInput,
    operation: Uuid,
) -> Result<ToolSuccess, ToolError> {
    let payload = serde_json::to_value(call_input).map_err(|e| ToolError::Failed(e.to_string()))?;
    let observer = match request.begin_mutation_with_binding(
        binding,
        "callTool".into(),
        payload,
        operation,
        Value::Null,
        Attachments::default(),
    ) {
        Ok(fut) => fut,
        Err(error) => {
            if let Err(cleanup) = request.finish().await {
                return Err(ToolError::CleanupUnconfirmed(cleanup));
            }
            return Err(ToolError::Failed(error));
        }
    };
    let mutation = match observer.await {
        Ok(mutation) => mutation,
        Err(error) => {
            if let Err(cleanup) = request.finish().await {
                return Err(ToolError::CleanupUnconfirmed(cleanup));
            }
            return Err(ToolError::Failed(error));
        }
    };
    let reference = mutation.reference.clone();
    let completion = mutation.completion().await;
    let reply = completion.reply;
    let request_cleanup = request.finish().await;
    if reply.reference != reference {
        return Err(ToolError::OutcomeUnknown(
            "Host mutation completion differs from its original reference".into(),
        ));
    }
    if let Err(message) = completion.cleanup {
        return Err(ToolError::OperationCleanupUnconfirmed {
            message,
            observation: Box::new(reply),
        });
    }
    if let Err(message) = request_cleanup {
        return Err(ToolError::OperationCleanupUnconfirmed {
            message,
            observation: Box::new(reply),
        });
    }
    decode_reply(reply)
}

fn decode_reply(reply: OperationReply) -> Result<ToolSuccess, ToolError> {
    match &reply.receipt {
        Receipt::Recorded {
            outcome: OperationOutcome::Returned { result },
            ..
        } => match result {
            OperationResult::Success { value } => {
                let parsed: Result<CallToolOutput, _> = serde_json::from_value(value.clone());
                let raw = ToolOutput::Operation(Box::new(reply));
                match parsed {
                    Ok(out) if out.is_error => {
                        let text = out
                            .content
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| out.content.to_string());
                        Ok(
                            ToolSuccess::projected(raw, DurableToolProjection::Text { text })
                                .reporting_error(true),
                        )
                    }
                    Ok(out) if !out.images.is_empty() => {
                        let mut parts = Vec::with_capacity(out.images.len() + 1);
                        match &out.content {
                            Value::Null => {}
                            Value::String(text) if text.is_empty() => {}
                            Value::String(text) => parts.push(ToolContent::Text(text.clone())),
                            other => parts.push(ToolContent::Text(other.to_string())),
                        }
                        for image in out.images {
                            parts.push(ToolContent::Media {
                                content: ContentBlock::Image {
                                    data: image.data,
                                    mime_type: image.mime_type,
                                },
                                detail: image.detail,
                            });
                        }
                        Ok(ToolSuccess::content(raw, parts))
                    }
                    Ok(out) => Ok(ToolSuccess::projected(
                        raw,
                        DurableToolProjection::Json { value: out.content },
                    )),
                    Err(error) => Ok(ToolSuccess::projected(
                        raw,
                        DurableToolProjection::Text {
                            text: format!("invalid plugin tool output: {error}"),
                        },
                    )
                    .reporting_error(true)),
                }
            }
            OperationResult::Failure { diagnostic } => {
                let text = diagnostic.clone();
                Ok(ToolSuccess::projected(
                    ToolOutput::Operation(Box::new(reply)),
                    DurableToolProjection::Text { text },
                )
                .reporting_error(true))
            }
        },
        Receipt::Recorded {
            outcome: OperationOutcome::NotExecuted { .. },
            ..
        } => Ok(ToolSuccess::projected(
            ToolOutput::Operation(Box::new(reply)),
            DurableToolProjection::Text {
                text: "plugin tool call was not executed".into(),
            },
        )
        .reporting_error(true)),
        Receipt::Recorded {
            outcome: OperationOutcome::Unresolved,
            ..
        } => Err(ToolError::OperationUnknown {
            message: "plugin tool call outcome is unresolved".into(),
            observation: Box::new(reply),
        }),
        Receipt::Recorded {
            outcome: OperationOutcome::Unknown { diagnostic },
            ..
        } => Err(ToolError::OperationUnknown {
            message: diagnostic.clone(),
            observation: Box::new(reply),
        }),
        Receipt::NotRecorded => Err(ToolError::OperationUnknown {
            message: "plugin tool call receipt was not recorded".into(),
            observation: Box::new(reply),
        }),
        Receipt::Unavailable { diagnostic } => Err(ToolError::OperationUnknown {
            message: diagnostic.clone(),
            observation: Box::new(reply),
        }),
    }
}

fn provider_keys(binding: &Binding) -> (ProviderOrderKey, ProviderEpochKey) {
    let instance = serde_json::to_string(binding.provider().instance()).expect("instance identity");
    let export = binding.export().to_owned();
    let deployment = binding
        .provider()
        .remote_target()
        .map_or("local", |target| target.deployment.as_str())
        .to_owned();
    let identity = format!("tool_provider:{instance}:{export}:{deployment}");
    (
        ProviderOrderKey {
            instance,
            export,
            deployment,
        },
        ProviderEpochKey {
            identity,
            registration_epoch: binding.registration_epoch(),
            execution_basis: binding.execution_basis().to_owned(),
        },
    )
}

fn prune_and_diff(
    discovered: &mut BTreeMap<String, DiscoveredProvider>,
    current: &[Binding],
) -> (bool, Vec<(ProviderOrderKey, ProviderEpochKey, Binding)>) {
    let mut live_by_id: BTreeMap<String, (ProviderOrderKey, ProviderEpochKey, Binding)> =
        BTreeMap::new();
    for binding in current {
        let (order, epoch) = provider_keys(binding);
        live_by_id.insert(epoch.identity.clone(), (order, epoch, binding.clone()));
    }
    let before = discovered.len();
    discovered.retain(|id, entry| {
        live_by_id
            .get(id)
            .is_some_and(|(_, next_epoch, _)| &entry.epoch == next_epoch)
    });
    let removed_any = discovered.len() != before;
    let to_discover = live_by_id
        .into_iter()
        .filter(|(id, _)| !discovered.contains_key(id))
        .map(|(_, value)| value)
        .collect();
    (removed_any, to_discover)
}

fn compatible_provider_binding(frozen: &ProviderBinding, current: &ProviderBinding) -> bool {
    current.provider_identity == frozen.provider_identity
        && current.nesting == frozen.nesting
        && current.semantics == frozen.semantics
        && current.input_projection == frozen.input_projection
        && super::driver::same_tool_contract(&frozen.definition, &current.definition)
}

enum DiscoveryOutcome {
    Discovered(DiscoveredProvider),
    Stopped,
    ConsumerUnavailable,
}

async fn discover_one_provider(
    services: &NativeServices,
    stop: &CancellationToken,
    timeout: Duration,
    order: ProviderOrderKey,
    epoch: ProviderEpochKey,
    binding: Binding,
) -> DiscoveryOutcome {
    if stop.is_cancelled() {
        return DiscoveryOutcome::Stopped;
    }
    let cancel = CancellationToken::new();
    let Ok(request) = services.request(maka_capabilities::call::Identity::Native, cancel.clone())
    else {
        return DiscoveryOutcome::ConsumerUnavailable;
    };
    let list_input =
        serde_json::to_value(ListToolsInput::default()).expect("ListToolsInput serializes");
    let call = match request.call_binding(
        binding.clone(),
        "listTools".into(),
        list_input,
        Attachments::default(),
    ) {
        Ok(fut) => fut,
        Err(error) => {
            tracing::warn!(
                target: "maka_agent_native::tool_providers",
                provider = %epoch.identity,
                %error,
                "failed to query plugin tool provider"
            );
            let _ = request.finish().await;
            return DiscoveryOutcome::Discovered(DiscoveredProvider {
                order,
                epoch,
                tools: Vec::new(),
            });
        }
    };
    let value = tokio::select! {
        _ = stop.cancelled() => {
            cancel.cancel();
            let _ = tokio::time::timeout(DISCOVERY_FINISH_TIMEOUT, request.finish()).await;
            return DiscoveryOutcome::Stopped;
        }
        outcome = tokio::time::timeout(timeout, call) => match outcome {
            Ok(Ok(value)) => {
                let _ = request.finish().await;
                value
            }
            Ok(Err(error)) => {
                tracing::warn!(
                    target: "maka_agent_native::tool_providers",
                    provider = %epoch.identity,
                    %error,
                    "plugin tool provider listTools failed"
                );
                let _ = request.finish().await;
                return DiscoveryOutcome::Discovered(DiscoveredProvider {
                    order,
                    epoch,
                    tools: Vec::new(),
                });
            }
            Err(_) => {
                tracing::warn!(
                    target: "maka_agent_native::tool_providers",
                    provider = %epoch.identity,
                    timeout_ms = timeout.as_millis() as u64,
                    "plugin tool provider listTools timed out; skipping provider"
                );
                cancel.cancel();
                let _ = tokio::time::timeout(DISCOVERY_FINISH_TIMEOUT, request.finish()).await;
                return DiscoveryOutcome::Discovered(DiscoveredProvider {
                    order,
                    epoch,
                    tools: Vec::new(),
                });
            }
        }
    };
    let output: ListToolsOutput = match serde_json::from_value(value) {
        Ok(output) => output,
        Err(error) => {
            tracing::warn!(
                target: "maka_agent_native::tool_providers",
                provider = %epoch.identity,
                %error,
                "invalid ListToolsOutput from plugin tool provider"
            );
            return DiscoveryOutcome::Discovered(DiscoveredProvider {
                order,
                epoch,
                tools: Vec::new(),
            });
        }
    };
    let mut tools = Vec::new();
    for tool in output.tools {
        if tool.name.trim().is_empty() || tool.description.trim().is_empty() {
            tracing::warn!(
                target: "maka_agent_native::tool_providers",
                provider = %epoch.identity,
                tool = %tool.name,
                "skipping plugin tool with empty name or description"
            );
            continue;
        }
        if !tool.input_schema.is_object() && !tool.input_schema.is_boolean() {
            tracing::warn!(
                target: "maka_agent_native::tool_providers",
                provider = %epoch.identity,
                tool = %tool.name,
                "skipping plugin tool with non-object/non-boolean input schema"
            );
            continue;
        }
        if let Some(key) = tool.presentation.as_deref()
            && let Err(error) = maka_agent_facts::display::validate_presentation(key)
        {
            tracing::warn!(
                target: "maka_agent_native::tool_providers",
                provider = %epoch.identity,
                tool = %tool.name,
                presentation = %key,
                %error,
                "skipping plugin tool with invalid presentation key"
            );
            continue;
        }
        let (input_projection, input_schema) = Projection::project(tool.input_schema);
        let nesting = if tool.nestable {
            ToolNesting::Nestable
        } else {
            ToolNesting::DirectOnly
        };
        let semantics = if tool.parallel {
            ToolSemantics::Parallel
        } else {
            ToolSemantics::ExclusiveStep
        };
        let definition = ToolDefinition {
            provider: None,
            name: tool.name.clone(),
            description: tool.description,
            input_schema,
            output_schema: None,
            freeform: None,
        };
        let registration = ToolRegistration {
            definition: definition.clone(),
            nesting,
            semantics,
            handler: ToolHandler::Declaration(tool.name.clone()),
        };
        tools.push(DiscoveredTool {
            registration,
            binding: ProviderBinding {
                provider_identity: epoch.identity.clone(),
                binding: binding.clone(),
                tool_name: tool.name,
                definition,
                nesting,
                semantics,
                input_projection,
                presentation: tool.presentation,
            },
        });
    }
    DiscoveryOutcome::Discovered(DiscoveredProvider {
        order,
        epoch,
        tools,
    })
}

fn format_settling_targets(targets: &[SettlingTarget]) -> Vec<String> {
    targets
        .iter()
        .map(|target| {
            let location = if target.path.is_empty() {
                serde_json::to_string(&target.instance).unwrap_or_default()
            } else {
                target.path.join("/")
            };
            format!("{}:{}({location})", target.package_id, target.export)
        })
        .collect()
}

async fn discover_providers(
    services: &NativeServices,
    stop: &CancellationToken,
    timeout: Duration,
    discovered: &mut BTreeMap<String, DiscoveredProvider>,
    targets: Vec<(ProviderOrderKey, ProviderEpochKey, Binding)>,
    in_flight: &std::sync::Mutex<BTreeSet<String>>,
) -> bool {
    let futures = targets.into_iter().map(|(order, epoch, binding)| {
        let identity = epoch.identity.clone();
        async move {
            let outcome =
                discover_one_provider(services, stop, timeout, order, epoch, binding).await;
            in_flight
                .lock()
                .expect("in-flight tool providers lock")
                .remove(&identity);
            outcome
        }
    });
    let mut terminated = false;
    for result in futures_util::future::join_all(futures).await {
        match result {
            DiscoveryOutcome::Discovered(provider) => {
                discovered.insert(provider.epoch.identity.clone(), provider);
            }
            DiscoveryOutcome::Stopped | DiscoveryOutcome::ConsumerUnavailable => {
                terminated = true;
            }
        }
    }
    terminated
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use maka_agent_api::tool_provider::{
        CallToolInput, CallToolOutput, ListToolsOutput, ProvidedTool, ToolImageOutput, contract,
    };
    use maka_agent_facts::durable::{ExecutionIdentity, RunId};
    use maka_agent_facts::tool_output::{ImageDetail, ProjectionPart};
    use maka_event_log::{
        ROOT_MIGRATIONS,
        root::{RootNamespaces, RootOwner},
        root_store::RootStore,
    };
    use maka_host_runtime::application::{
        Handler, HandlerError, HandlerResult, HandlerValue, NativeActivation, NativeRegistry,
        host::{Configuration, Host, LifecycleMode, Options},
    };
    use maka_packages::Package;
    use maka_plugin_core::{
        contract::{Availability, Cardinality, Contract, Export, Import, Interface, Transport},
        package::{Declaration, EntryDeclaration, Implementation},
        runtime::Published,
    };
    use maka_sandbox::Sandbox;
    use serde_json::json;
    use std::collections::BTreeMap;
    use tokio::sync::oneshot;

    fn make_pkg(id: &str, declaration: Declaration) -> Package {
        let manifest = json!({
            "schemaVersion": 1,
            "id": id,
            "displayName": id,
            "description": "test",
            "application": declaration,
        });
        let mut files = BTreeMap::new();
        files.insert(
            "maka.extension.json".into(),
            serde_json::to_vec(&manifest).unwrap(),
        );
        Package::new(files).unwrap()
    }

    struct HealthyProvider {
        parallel_barrier: Arc<tokio::sync::Barrier>,
        both_in_flight: Arc<tokio::sync::Notify>,
        release_sibling: Arc<tokio::sync::Notify>,
    }
    impl Handler for HealthyProvider {
        fn call(
            &self,
            method: String,
            input: Value,
            context: maka_host_runtime::application::Context,
        ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
            let barrier = self.parallel_barrier.clone();
            let both_in_flight = self.both_in_flight.clone();
            let release_sibling = self.release_sibling.clone();
            Box::pin(async move {
                match method.as_str() {
                    "listTools" => Ok(HandlerValue::Json(
                        serde_json::to_value(ListToolsOutput {
                            tools: vec![
                                ProvidedTool {
                                    name: "Read".into(),
                                    description: "colliding builtin".into(),
                                    input_schema: json!({"type": "object"}),
                                    nestable: false,
                                    parallel: false,
                                    presentation: None,
                                },
                                ProvidedTool {
                                    name: "exec".into(),
                                    description: "reserved code mode name".into(),
                                    input_schema: json!({"type": "object"}),
                                    nestable: true,
                                    parallel: false,
                                    presentation: None,
                                },
                                ProvidedTool {
                                    name: "BadSchemaTool".into(),
                                    description: "broken schema".into(),
                                    input_schema: json!({"type": 12345}),
                                    nestable: true,
                                    parallel: false,
                                    presentation: None,
                                },
                                ProvidedTool {
                                    name: "BadPresentationTool".into(),
                                    description: "invalid presentation key".into(),
                                    input_schema: json!({"type": "object"}),
                                    nestable: true,
                                    parallel: false,
                                    presentation: Some("invalid presentation key".into()),
                                },
                                ProvidedTool {
                                    name: "ArtifactCreate".into(),
                                    description: "create artifact".into(),
                                    input_schema: json!({"type": "object"}),
                                    nestable: true,
                                    parallel: false,
                                    presentation: Some(
                                        "openartifacts.open-artifacts@1/ArtifactCreate".into(),
                                    ),
                                },
                                ProvidedTool {
                                    name: "ArtifactPreview".into(),
                                    description: "inspect artifact snapshot".into(),
                                    input_schema: json!({"type": "object"}),
                                    nestable: true,
                                    parallel: true,
                                    presentation: None,
                                },
                            ],
                        })
                        .unwrap(),
                    )),
                    "callTool" => {
                        let req: CallToolInput = serde_json::from_value(input).unwrap();
                        if req
                            .arguments
                            .get("parallelBarrier")
                            .and_then(Value::as_bool)
                            == Some(true)
                        {
                            barrier.wait().await;
                            if req.arguments.get("waitForCancel").and_then(Value::as_bool)
                                == Some(true)
                            {
                                both_in_flight.notify_one();
                                context.scope().cancellation.cancelled().await;
                                return Err(HandlerError::from("cancelled"));
                            }
                            // Stay in-flight until the test explicitly releases us after cancelling A.
                            release_sibling.notified().await;
                            return Ok(HandlerValue::Json(
                                serde_json::to_value(CallToolOutput {
                                    content: json!({ "parallelOk": req.arguments["id"] }),
                                    is_error: false,
                                    images: Vec::new(),
                                })
                                .unwrap(),
                            ));
                        }
                        if req.arguments.get("fail").and_then(Value::as_bool) == Some(true) {
                            return Ok(HandlerValue::Json(
                                serde_json::to_value(CallToolOutput {
                                    content: json!("artifact rejected"),
                                    is_error: true,
                                    images: Vec::new(),
                                })
                                .unwrap(),
                            ));
                        }
                        if req.arguments.get("withImage").and_then(Value::as_bool) == Some(true) {
                            // Valid 1x1 transparent PNG.
                            const ONE_BY_ONE_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";
                            // First 16 bytes of the real PNG (valid 8-byte signature, truncated before IHDR width/height).
                            const TRUNCATED_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUg==";
                            // Canonical base64 for "not a png" (valid base64, invalid PNG bytes).
                            const NON_IMAGE_BYTES_B64: &str = "bm90IGEgcG5n";
                            let (data, mime_type) = if req
                                .arguments
                                .get("corruptImage")
                                .and_then(Value::as_bool)
                                == Some(true)
                            {
                                ("not-valid-base64!!!".into(), "image/png".into())
                            } else if req.arguments.get("truncatedPng").and_then(Value::as_bool)
                                == Some(true)
                            {
                                (TRUNCATED_PNG_B64.into(), "image/png".into())
                            } else if req.arguments.get("truncatedAvif").and_then(Value::as_bool)
                                == Some(true)
                            {
                                // 32-byte ftyp-only AVIF container with valid avif brand but no image dimensions.
                                let truncated_avif =
                                    b"\x00\x00\x00\x20ftypavif\x00\x00\x00\x00avifmif1miafMA1B";
                                (
                                    base64::engine::general_purpose::STANDARD
                                        .encode(truncated_avif),
                                    "image/avif".into(),
                                )
                            } else if req.arguments.get("validAvif").and_then(Value::as_bool)
                                == Some(true)
                            {
                                // Minimal AVIF container: ftyp(avif) + meta/iprp/ipco/ispe(1x1).
                                let mut avif = Vec::new();
                                avif.extend_from_slice(
                                    b"\x00\x00\x00\x18ftypavif\x00\x00\x00\x00avifmif1",
                                );
                                avif.extend_from_slice(b"\x00\x00\x00\x30meta\x00\x00\x00\x00");
                                avif.extend_from_slice(b"\x00\x00\x00\x24iprp");
                                avif.extend_from_slice(b"\x00\x00\x00\x1cipco");
                                avif.extend_from_slice(b"\x00\x00\x00\x14ispe\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x01");
                                (
                                    base64::engine::general_purpose::STANDARD.encode(&avif),
                                    "image/avif".into(),
                                )
                            } else if req.arguments.get("nonAvifHeif").and_then(Value::as_bool)
                                == Some(true)
                            {
                                // Valid 1x1 HEIF container without avif/avis brand must be rejected for image/avif.
                                let mut heif = Vec::new();
                                heif.extend_from_slice(
                                    b"\x00\x00\x00\x18ftypmif1\x00\x00\x00\x00mif1heic",
                                );
                                heif.extend_from_slice(b"\x00\x00\x00\x30meta\x00\x00\x00\x00");
                                heif.extend_from_slice(b"\x00\x00\x00\x24iprp");
                                heif.extend_from_slice(b"\x00\x00\x00\x1cipco");
                                heif.extend_from_slice(b"\x00\x00\x00\x14ispe\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x01");
                                (
                                    base64::engine::general_purpose::STANDARD.encode(&heif),
                                    "image/avif".into(),
                                )
                            } else if req.arguments.get("nonImageBytes").and_then(Value::as_bool)
                                == Some(true)
                            {
                                (NON_IMAGE_BYTES_B64.into(), "image/png".into())
                            } else {
                                (ONE_BY_ONE_PNG_B64.into(), "image/png".into())
                            };
                            return Ok(HandlerValue::Json(
                                serde_json::to_value(CallToolOutput {
                                    content: json!("rendered preview"),
                                    is_error: false,
                                    images: vec![ToolImageOutput {
                                        data,
                                        mime_type,
                                        detail: Some(ImageDetail::High),
                                    }],
                                })
                                .unwrap(),
                            ));
                        }
                        Ok(HandlerValue::Json(
                            serde_json::to_value(CallToolOutput {
                                content: json!({
                                    "tool": req.name,
                                    "session": req.session_id,
                                    "workspace": req.workspace_path,
                                    "args": req.arguments,
                                    "sandbox": format!("{:?}", context.scope().sandbox_floor()),
                                }),
                                is_error: false,
                                images: Vec::new(),
                            })
                            .unwrap(),
                        ))
                    }
                    other => Err(HandlerError::Returned {
                        diagnostic: format!("unexpected method {other}"),
                    }),
                }
            })
        }
    }

    struct BrokenProvider;
    impl Handler for BrokenProvider {
        fn call(
            &self,
            _method: String,
            _input: Value,
            _context: maka_host_runtime::application::Context,
        ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
            Box::pin(async {
                Err(HandlerError::Returned {
                    diagnostic: "provider crashed".into(),
                })
            })
        }
    }

    struct HungProvider;
    impl Handler for HungProvider {
        fn call(
            &self,
            _method: String,
            _input: Value,
            context: maka_host_runtime::application::Context,
        ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
            Box::pin(async move {
                context.scope().cancellation.cancelled().await;
                Err(HandlerError::Returned {
                    diagnostic: "cancelled".into(),
                })
            })
        }
    }

    #[test]
    fn floor_policy_blocks_isolated_runs_and_unknown_receipts_preserve_outcome_unknown() {
        assert!(require_compatible_floor(&Sandbox::Disabled).is_ok());
        assert!(
            require_compatible_floor(&Sandbox::External {
                network: maka_sandbox::Network::Denied,
            })
            .is_err()
        );
        let sample_ref = maka_plugin_core::operation::RecoveryRef {
            source: maka_plugin_core::deployment::DeploymentRef {
                state_domain: "domain".into(),
                deployment: Uuid::new_v4(),
                revision: 1,
            },
            namespace: maka_plugin_core::composition::InstanceId(vec![Uuid::new_v4()]),
            export: "tools".into(),
            method: "callTool".into(),
            operation: Uuid::new_v4(),
            fingerprint: "fp".into(),
            contract: maka_plugin_core::operation::RecoveryContract::for_method(
                &contract(),
                "callTool",
            )
            .unwrap(),
            recovery: maka_plugin_core::operation::RecoveryProtocol::JournalV1,
        };
        let not_recorded = decode_reply(OperationReply {
            reference: sample_ref.clone(),
            receipt: Receipt::NotRecorded,
        });
        assert!(matches!(
            not_recorded,
            Err(ToolError::OperationUnknown { ref observation, .. })
                if observation.reference == sample_ref
        ));
        let unavailable = decode_reply(OperationReply {
            reference: sample_ref.clone(),
            receipt: Receipt::Unavailable {
                diagnostic: "journal unavailable".into(),
            },
        });
        assert!(matches!(
            unavailable,
            Err(ToolError::OperationUnknown { ref observation, .. })
                if observation.reference == sample_ref
        ));
    }

    #[tokio::test]
    async fn isolates_bad_tools_and_hung_providers_and_dispatches_with_sandbox_floor() {
        let make_provider_pkg = |id: &str| {
            make_pkg(
                id,
                Declaration {
                    host: Some(EntryDeclaration {
                        implementation: Implementation::Native {
                            implementation: id.into(),
                        },
                        configuration: json!({"type": "object"}).into(),
                        imports: BTreeMap::new(),
                        exports: BTreeMap::from([(
                            "tools".into(),
                            Export {
                                contract: contract(),
                                availability: Availability::Required,
                            },
                        )]),
                    }),
                    hosts: BTreeMap::new(),
                    ui: None,
                    composition: None,
                },
            )
        };
        let healthy_pkg = make_provider_pkg("test.provider.healthy");
        let broken_pkg = make_provider_pkg("test.provider.broken");
        let hung_pkg = make_provider_pkg("test.provider.hung");

        let probe_contract = Contract {
            name: "test.Consumer".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::new(),
            },
        };
        let consumer_pkg = make_pkg(
            "test.consumer",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.consumer".into(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::from([
                        (
                            IMPORT.into(),
                            Import {
                                contract: contract(),
                                cardinality: Cardinality::Dynamic { max: 32 },
                            },
                        ),
                        (
                            "endpoint".into(),
                            Import {
                                contract: contract(),
                                cardinality: Cardinality::One,
                            },
                        ),
                    ]),
                    exports: BTreeMap::from([(
                        "consumer".into(),
                        Export {
                            contract: probe_contract.clone(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );

        let (tx, rx) = oneshot::channel::<NativeServices>();
        let tx = Arc::new(tokio::sync::Mutex::new(Some(tx)));

        let both_in_flight = Arc::new(tokio::sync::Notify::new());
        let both_in_flight_for_provider = both_in_flight.clone();
        let release_sibling = Arc::new(tokio::sync::Notify::new());
        let release_sibling_for_provider = release_sibling.clone();
        let mut native = NativeRegistry::default();
        native
            .insert(
                "test.provider.healthy".into(),
                Arc::new(move |_, _| {
                    let both_in_flight = both_in_flight_for_provider.clone();
                    let release_sibling = release_sibling_for_provider.clone();
                    Box::pin(async move {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "tools".into(),
                                Published {
                                    contract: contract(),
                                    value: Arc::new(HealthyProvider {
                                        parallel_barrier: Arc::new(tokio::sync::Barrier::new(2)),
                                        both_in_flight: both_in_flight.clone(),
                                        release_sibling: release_sibling.clone(),
                                    })
                                        as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();
        native
            .insert(
                "test.provider.broken".into(),
                Arc::new(|_, _| {
                    Box::pin(async {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "tools".into(),
                                Published {
                                    contract: contract(),
                                    value: Arc::new(BrokenProvider) as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();
        native
            .insert(
                "test.provider.hung".into(),
                Arc::new(|_, _| {
                    Box::pin(async {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "tools".into(),
                                Published {
                                    contract: contract(),
                                    value: Arc::new(HungProvider) as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();
        let probe_contract_clone = probe_contract.clone();
        native
            .insert(
                "test.consumer".into(),
                Arc::new(move |ctx, _| {
                    let tx = tx.clone();
                    let probe_contract_clone = probe_contract_clone.clone();
                    Box::pin(async move {
                        if let Some(sender) = tx.lock().await.take() {
                            let _ = sender.send(ctx.services());
                        }
                        struct Dummy;
                        impl Handler for Dummy {
                            fn call(
                                &self,
                                _: String,
                                _: Value,
                                _: maka_host_runtime::application::Context,
                            ) -> futures_util::future::BoxFuture<'static, HandlerResult>
                            {
                                Box::pin(async { Ok(HandlerValue::Json(Value::Null)) })
                            }
                        }
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "consumer".into(),
                                Published {
                                    contract: probe_contract_clone,
                                    value: Arc::new(Dummy) as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let root = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());
        let deployment = Uuid::new_v4();
        let consumer_key = Uuid::new_v4();
        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "broken": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": broken_pkg.application_ref()},
                            "usePackage": "host"
                        },
                        "hung": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": hung_pkg.application_ref()},
                            "usePackage": "host"
                        },
                        "healthy": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": healthy_pkg.application_ref()},
                            "usePackage": "host"
                        },
                        "consumer": {
                            "key": consumer_key,
                            "package": {"source": "pinned", "package": consumer_pkg.application_ref()},
                            "usePackage": "host",
                            "bindings": {
                                "toolProviders": [
                                    {"kind": "instance", "path": ["broken"], "export": "tools"},
                                    {"kind": "instance", "path": ["hung"], "export": "tools"},
                                    {"kind": "instance", "path": ["healthy"], "export": "tools"}
                                ],
                                "endpoint": [
                                    {"kind": "instance", "path": ["healthy"], "export": "tools"}
                                ]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![broken_pkg, hung_pkg, healthy_pkg, consumer_pkg],
            )
            .await
            .unwrap();

        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "tools": {
                    "consumer": [consumer_key],
                    "import": "endpoint",
                    "grant": { "methods": ["listTools"], "recovery": false }
                }
            }))
            .unwrap(),
            product_methods: Default::default(),
        };
        store
            .select_committed_application_launch(
                source,
                serde_json::to_value(&configuration).unwrap(),
            )
            .await
            .unwrap();

        let _host = Host::open_with_options(
            store.clone(),
            deployment,
            native,
            None,
            configuration,
            Options {
                lifecycle_mode: LifecycleMode::Ephemeral,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let services = rx.await.unwrap();
        let builtin_read = ToolRegistration {
            definition: ToolDefinition {
                provider: None,
                name: "Read".into(),
                description: "builtin read".into(),
                input_schema: json!({"type": "object"}),
                output_schema: None,
                freeform: None,
            },
            nesting: ToolNesting::Nestable,
            semantics: ToolSemantics::Parallel,
            handler: ToolHandler::Declaration("Read".into()),
        };
        let base_catalog = crate::tools::Declarations::from_catalog(
            maka_tools::ToolCatalog::new(std::iter::once(builtin_read)).unwrap(),
        );
        let workers = TaskTracker::new();
        let stop = CancellationToken::new();
        let registry = Registry::start_with_timeout(
            services.clone(),
            &base_catalog,
            &workers,
            stop.clone(),
            Duration::from_millis(120),
        );
        // Wait briefly for dynamic providers that activated concurrently with consumer.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        let snapshot = loop {
            let snap = registry.snapshot();
            if snap.definitions.len() == 2 {
                break snap;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for healthy tool provider discovery, got {:?}",
                snap.definitions.iter().map(|d| &d.name).collect::<Vec<_>>()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let defs = snapshot.definitions.clone();
        let frozen_bindings = snapshot.internal_bindings.clone();
        let catalog = base_catalog
            .clone()
            .with_additional(snapshot.registrations.clone())
            .unwrap();

        assert_eq!(defs.len(), 2);
        assert_eq!(defs[0].name, "ArtifactCreate");
        assert_eq!(defs[1].name, "ArtifactPreview");
        assert!(catalog.as_catalog().contains("ArtifactCreate"));
        assert!(catalog.as_catalog().contains("ArtifactPreview"));
        assert_eq!(
            catalog.as_catalog().semantics("ArtifactCreate"),
            Ok(ToolSemantics::ExclusiveStep)
        );
        assert_eq!(
            catalog.as_catalog().semantics("ArtifactPreview"),
            Ok(ToolSemantics::Parallel)
        );
        assert!(!catalog.as_catalog().contains("BadSchemaTool"));
        assert!(!catalog.as_catalog().contains("BadPresentationTool"));
        assert!(!catalog.as_catalog().contains("exec"));
        assert_eq!(snapshot.bindings.len(), 2);

        let create_binding = snapshot.bindings["ArtifactCreate"].binding.clone();
        let preview_binding = snapshot.bindings["ArtifactPreview"].binding.clone();
        assert_eq!(
            snapshot.bindings["ArtifactCreate"].presentation.as_deref(),
            Some("openartifacts.open-artifacts@1/ArtifactCreate")
        );
        let bound_id = frozen_bindings
            .get("ArtifactCreate")
            .and_then(|v| v.as_deref())
            .expect("plugin tool must freeze stable provider identity");
        assert!(
            bound_id.starts_with("tool_provider:") && bound_id.ends_with(":tools:local"),
            "unexpected frozen provider identity: {bound_id}"
        );

        let execution = ExecutionIdentity {
            session_id: "session-42".into(),
            turn_id: "turn-1".into(),
            run_id: RunId::new(),
        };
        let op = crate::tools::operation_uuid(&execution, "op-1");
        let req = services
            .request(
                maka_capabilities::call::Identity::Agent {
                    execution: execution.clone(),
                    operation_id: Some("op-1".into()),
                },
                CancellationToken::new(),
            )
            .unwrap()
            .with_sandbox_floor(&Sandbox::Disabled)
            .unwrap();
        // Healthy ToolProvider bindings stored in mcp::Catalog.bindings must NOT be
        // misclassified as disconnected MCP connections, while disconnected MCP bindings still fail.
        let mut mixed_bindings = frozen_bindings.clone();
        mixed_bindings.insert(
            "mcp__demo__ping".into(),
            Some("mcp:demo:00000000-0000-0000-0000-000000000001".into()),
        );
        let mcp_catalog = crate::mcp::Catalog {
            revision: None,
            client_mcp: None,
            plugin_overlay: false,
            live_bindings: Vec::new(),
            live_servers: Arc::new(BTreeMap::new()),
            _parent: None,
            _layer_owner: None,
            tools: catalog.clone(),
            definitions: Arc::new(defs.clone()),
            bindings: Arc::new(mixed_bindings),
        };
        assert_eq!(
            mcp_catalog.unavailable_selected_binding(["ArtifactCreate"]),
            None,
            "ToolProvider frozen binding must not trigger MCP unavailability"
        );
        assert_eq!(
            mcp_catalog.unavailable_selected_binding(["ArtifactCreate", "mcp__demo__ping"]),
            Some("mcp__demo__ping"),
            "disconnected MCP binding must still be detected as unavailable"
        );

        let ok_out = dispatch_call(
            req,
            create_binding.clone(),
            CallToolInput {
                name: "ArtifactCreate".into(),
                arguments: json!({"title": "demo"}),
                session_id: "session-42".into(),
                workspace_path: Some("/tmp/ws".into()),
            },
            op,
        )
        .await
        .unwrap()
        .into_durable("call-1", std::time::SystemTime::now(), &execution)
        .unwrap();
        let expected_ok_content = json!({
            "tool": "ArtifactCreate",
            "session": "session-42",
            "workspace": "/tmp/ws",
            "args": {"title": "demo"},
            "sandbox": "Disabled",
        });
        assert!(!ok_out.is_error);
        let ToolOutput::Operation(ok_reply) = ok_out.output else {
            panic!("expected Operation output");
        };
        assert_eq!(ok_reply.reference.operation, op);
        assert_eq!(
            ok_out.projection,
            DurableToolProjection::Json {
                value: expected_ok_content.clone(),
            }
        );
        // Code Mode live & replay delivery unwraps content directly (never {content, isError}).
        let ok_stored = maka_agent_facts::tool_output::OperationProjection::record(
            &ok_reply,
            ok_out.projection.clone(),
        )
        .unwrap();
        assert_eq!(
            super::super::driver_cells::operation_output(
                *ok_reply,
                Some(super::super::driver_cells::OperationImageProjection::Stored(ok_stored)),
            )
            .unwrap()
            .into_code_value()
            .unwrap(),
            expected_ok_content
        );

        let err_op = Uuid::new_v4();
        let err_req = services
            .request(
                maka_capabilities::call::Identity::Agent {
                    execution: execution.clone(),
                    operation_id: Some("op-2".into()),
                },
                CancellationToken::new(),
            )
            .unwrap();
        let err_out = dispatch_call(
            err_req,
            create_binding.clone(),
            CallToolInput {
                name: "ArtifactCreate".into(),
                arguments: json!({"fail": true}),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            err_op,
        )
        .await
        .unwrap()
        .into_durable("call-2", std::time::SystemTime::now(), &execution)
        .unwrap();
        assert!(err_out.is_error);
        let ToolOutput::Operation(err_reply) = err_out.output else {
            panic!("expected Operation output");
        };
        assert_eq!(err_reply.reference.operation, err_op);
        assert_eq!(
            err_out.projection,
            DurableToolProjection::Text {
                text: "artifact rejected".into(),
            }
        );
        // Code Mode live & replay delivery rejects into catch when provider sets isError: true.
        let err_stored = maka_agent_facts::tool_output::OperationProjection::record(
            &err_reply,
            err_out.projection.clone(),
        )
        .unwrap();
        assert!(matches!(
            super::super::driver_cells::operation_output(
                *err_reply,
                Some(super::super::driver_cells::OperationImageProjection::Stored(err_stored)),
            ),
            Err(ToolError::Failed(msg)) if msg == "artifact rejected"
        ));

        // Image output projects to durable Content + Artifact with ImageDetail and
        // materializes as MCP image blocks in Code Mode.
        let img_op = Uuid::new_v4();
        let img_req = services
            .request(
                maka_capabilities::call::Identity::Agent {
                    execution: execution.clone(),
                    operation_id: Some("op-3".into()),
                },
                CancellationToken::new(),
            )
            .unwrap();
        let img_out = dispatch_call(
            img_req,
            preview_binding.clone(),
            CallToolInput {
                name: "ArtifactPreview".into(),
                arguments: json!({ "withImage": true }),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            img_op,
        )
        .await
        .unwrap()
        .into_durable("call-3", std::time::SystemTime::now(), &execution)
        .unwrap();
        assert!(!img_out.is_error);
        assert_eq!(img_out.artifacts.len(), 1);
        assert_eq!(
            img_out.artifacts[0].artifact().mime_type.as_deref(),
            Some("image/png")
        );
        let DurableToolProjection::Content { parts } = &img_out.projection else {
            panic!(
                "expected Content projection for image output, got {:?}",
                img_out.projection
            );
        };
        assert_eq!(parts.len(), 2);
        assert_eq!(
            parts[0],
            ProjectionPart::Text {
                text: "rendered preview".into()
            }
        );
        let ProjectionPart::Artifact { image } = &parts[1] else {
            panic!("expected Artifact part, got {:?}", parts[1]);
        };
        assert_eq!(image.mime_type, "image/png");
        assert_eq!(image.detail, Some(ImageDetail::High));

        let ToolOutput::Operation(img_reply) = img_out.output else {
            panic!("expected Operation output");
        };
        let img_stored = maka_agent_facts::tool_output::OperationProjection::record(
            &img_reply,
            img_out.projection.clone(),
        )
        .unwrap();
        let returned_img = super::super::driver_cells::operation_output_with_images(
            *img_reply,
            Some(super::super::driver_cells::OperationImageProjection::Stored(img_stored)),
        )
        .unwrap();
        assert_eq!(returned_img.images.len(), 1);
        assert_eq!(&returned_img.images[0], image);
        let code_img = returned_img.output.into_code_value().unwrap();
        assert_eq!(
            code_img["content"][0],
            json!({ "type": "text", "text": "rendered preview" })
        );
        assert_eq!(code_img["content"][1]["kind"], json!("image"));
        assert_eq!(code_img["content"][1]["mimeType"], json!("image/png"));
        assert_eq!(code_img["content"][1]["detail"], json!("high"));
        assert_eq!(code_img["content"][1]["ref"]["kind"], json!("session_file"));
        assert!(
            code_img["content"][1].get("data").is_none(),
            "Code Mode must deliver lightweight artifact ref instead of raw base64"
        );

        // Corrupt base64 degrades to Failure and rejects in Code Mode instead of poisoning the Cell.
        let bad_img_op = Uuid::new_v4();
        let bad_img_req = services
            .request(
                maka_capabilities::call::Identity::Agent {
                    execution: execution.clone(),
                    operation_id: Some("op-4".into()),
                },
                CancellationToken::new(),
            )
            .unwrap();
        let bad_img_out = dispatch_call(
            bad_img_req,
            preview_binding.clone(),
            CallToolInput {
                name: "ArtifactPreview".into(),
                arguments: json!({ "withImage": true, "corruptImage": true }),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            bad_img_op,
        )
        .await
        .unwrap()
        .into_durable("call-4", std::time::SystemTime::now(), &execution)
        .unwrap();
        assert_eq!(bad_img_out.projection, DurableToolProjection::Failure);
        assert!(bad_img_out.artifacts.is_empty());
        let ToolOutput::Operation(bad_img_reply) = bad_img_out.output else {
            panic!("expected Operation output");
        };
        let bad_stored = maka_agent_facts::tool_output::OperationProjection::record(
            &bad_img_reply,
            bad_img_out.projection.clone(),
        )
        .unwrap();
        assert!(matches!(
            super::super::driver_cells::operation_output(
                *bad_img_reply,
                Some(super::super::driver_cells::OperationImageProjection::Stored(bad_stored)),
            ),
            Err(ToolError::Failed(_))
        ));

        // Canonical base64 wrapping non-image bytes must fail magic-byte validation too.
        let fake_img_op = Uuid::new_v4();
        let fake_img_req = services
            .request(
                maka_capabilities::call::Identity::Agent {
                    execution: execution.clone(),
                    operation_id: Some("op-5".into()),
                },
                CancellationToken::new(),
            )
            .unwrap();
        let fake_img_out = dispatch_call(
            fake_img_req,
            preview_binding.clone(),
            CallToolInput {
                name: "ArtifactPreview".into(),
                arguments: json!({ "withImage": true, "nonImageBytes": true }),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            fake_img_op,
        )
        .await
        .unwrap()
        .into_durable("call-5", std::time::SystemTime::now(), &execution)
        .unwrap();
        assert_eq!(fake_img_out.projection, DurableToolProjection::Failure);
        assert!(fake_img_out.artifacts.is_empty());
        let ToolOutput::Operation(fake_img_reply) = fake_img_out.output else {
            panic!("expected Operation output");
        };
        let fake_stored = maka_agent_facts::tool_output::OperationProjection::record(
            &fake_img_reply,
            fake_img_out.projection.clone(),
        )
        .unwrap();
        assert!(matches!(
            super::super::driver_cells::operation_output(
                *fake_img_reply,
                Some(super::super::driver_cells::OperationImageProjection::Stored(fake_stored)),
            ),
            Err(ToolError::Failed(_))
        ));

        // Truncated PNG (valid 8-byte PNG signature, truncated to 16 bytes before IHDR dimensions)
        // must fail header/dimension validation instead of producing a broken image artifact.
        let trunc_img_op = Uuid::new_v4();
        let trunc_img_req = services
            .request(
                maka_capabilities::call::Identity::Agent {
                    execution: execution.clone(),
                    operation_id: Some("op-6".into()),
                },
                CancellationToken::new(),
            )
            .unwrap();
        let trunc_img_out = dispatch_call(
            trunc_img_req,
            preview_binding.clone(),
            CallToolInput {
                name: "ArtifactPreview".into(),
                arguments: json!({ "withImage": true, "truncatedPng": true }),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            trunc_img_op,
        )
        .await
        .unwrap()
        .into_durable("call-6", std::time::SystemTime::now(), &execution)
        .unwrap();
        assert_eq!(trunc_img_out.projection, DurableToolProjection::Failure);
        assert!(trunc_img_out.artifacts.is_empty());
        let ToolOutput::Operation(trunc_img_reply) = trunc_img_out.output else {
            panic!("expected Operation output");
        };
        let trunc_stored = maka_agent_facts::tool_output::OperationProjection::record(
            &trunc_img_reply,
            trunc_img_out.projection.clone(),
        )
        .unwrap();
        assert!(matches!(
            super::super::driver_cells::operation_output(
                *trunc_img_reply,
                Some(super::super::driver_cells::OperationImageProjection::Stored(trunc_stored)),
            ),
            Err(ToolError::Failed(_))
        ));

        // Truncated ftyp-only AVIF (valid avif brand, zero image dimensions) must fail instead of
        // persisting an unrenderable image artifact.
        let trunc_avif_out = dispatch_call(
            services
                .request(
                    maka_capabilities::call::Identity::Agent {
                        execution: execution.clone(),
                        operation_id: Some("op-7".into()),
                    },
                    CancellationToken::new(),
                )
                .unwrap(),
            preview_binding.clone(),
            CallToolInput {
                name: "ArtifactPreview".into(),
                arguments: json!({ "withImage": true, "truncatedAvif": true }),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            Uuid::new_v4(),
        )
        .await
        .unwrap()
        .into_durable("call-7", std::time::SystemTime::now(), &execution)
        .unwrap();
        assert_eq!(trunc_avif_out.projection, DurableToolProjection::Failure);
        assert!(trunc_avif_out.artifacts.is_empty());

        // Non-AVIF HEIF (valid ispe 1x1 dimensions but only mif1/heic brands) must be rejected
        // when declared as image/avif.
        let non_avif_out = dispatch_call(
            services
                .request(
                    maka_capabilities::call::Identity::Agent {
                        execution: execution.clone(),
                        operation_id: Some("op-8".into()),
                    },
                    CancellationToken::new(),
                )
                .unwrap(),
            preview_binding.clone(),
            CallToolInput {
                name: "ArtifactPreview".into(),
                arguments: json!({ "withImage": true, "nonAvifHeif": true }),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            Uuid::new_v4(),
        )
        .await
        .unwrap()
        .into_durable("call-8", std::time::SystemTime::now(), &execution)
        .unwrap();
        assert_eq!(non_avif_out.projection, DurableToolProjection::Failure);
        assert!(non_avif_out.artifacts.is_empty());

        // Valid AVIF with avif brand and non-zero ispe dimensions must succeed.
        let valid_avif_out = dispatch_call(
            services
                .request(
                    maka_capabilities::call::Identity::Agent {
                        execution: execution.clone(),
                        operation_id: Some("op-9".into()),
                    },
                    CancellationToken::new(),
                )
                .unwrap(),
            preview_binding.clone(),
            CallToolInput {
                name: "ArtifactPreview".into(),
                arguments: json!({ "withImage": true, "validAvif": true }),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            Uuid::new_v4(),
        )
        .await
        .unwrap()
        .into_durable("call-9", std::time::SystemTime::now(), &execution)
        .unwrap();
        assert_eq!(valid_avif_out.artifacts.len(), 1);
        assert_eq!(
            valid_avif_out.artifacts[0].artifact().mime_type.as_deref(),
            Some("image/avif")
        );

        // Two concurrent calls to parallel ArtifactPreview overlap via a 2-party barrier.
        // Cancel A while B is still held inside the handler, verify A terminates, then release
        // B and verify B completes cleanly without cross-cancellation.
        let cancel_a = CancellationToken::new();
        let cancel_b = CancellationToken::new();
        let req_a = services
            .request(
                maka_capabilities::call::Identity::Agent {
                    execution: execution.clone(),
                    operation_id: Some("par-a".into()),
                },
                cancel_a.clone(),
            )
            .unwrap();
        let req_b = services
            .request(
                maka_capabilities::call::Identity::Agent {
                    execution: execution.clone(),
                    operation_id: Some("par-b".into()),
                },
                cancel_b.clone(),
            )
            .unwrap();
        let fut_a = tokio::spawn(dispatch_call(
            req_a,
            preview_binding.clone(),
            CallToolInput {
                name: "ArtifactPreview".into(),
                arguments: json!({ "parallelBarrier": true, "waitForCancel": true, "id": "a" }),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            Uuid::new_v4(),
        ));
        let fut_b = tokio::spawn(dispatch_call(
            req_b,
            preview_binding.clone(),
            CallToolInput {
                name: "ArtifactPreview".into(),
                arguments: json!({ "parallelBarrier": true, "waitForCancel": false, "id": "b" }),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            Uuid::new_v4(),
        ));

        // Wait until both A and B have crossed the 2-party barrier concurrently,
        // then cancel A while B is still parked inside the handler behind release_sibling.
        tokio::time::timeout(Duration::from_secs(5), both_in_flight.notified())
            .await
            .expect("both parallel calls must enter handler concurrently");
        cancel_a.cancel();
        let res_a = tokio::time::timeout(Duration::from_secs(5), fut_a)
            .await
            .expect("cancelled call A must terminate while B is still in-flight")
            .unwrap()
            .unwrap()
            .into_durable("par-a", std::time::SystemTime::now(), &execution)
            .unwrap();
        assert!(res_a.is_error);

        // Now release B and verify it completes unaffected.
        release_sibling.notify_one();
        let res_b = tokio::time::timeout(Duration::from_secs(5), fut_b)
            .await
            .expect("sibling B must complete after A was cancelled")
            .unwrap()
            .unwrap()
            .into_durable("par-b", std::time::SystemTime::now(), &execution)
            .unwrap();
        assert!(!res_b.is_error);
        assert_eq!(
            res_b.projection,
            DurableToolProjection::Json {
                value: json!({ "parallelOk": "b" }),
            }
        );

        stop.cancel();
        workers.close();
        workers.wait().await;
    }

    #[tokio::test]
    async fn dynamic_tool_providers_hot_reload_without_retiring_agent_consumer() {
        use maka_host_runtime::application::{Application, transport::PeerPolicy};
        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

        let dir = tempfile::tempdir().unwrap();
        let root = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());

        let consumer_opens = Arc::new(AtomicUsize::new(0));
        let provider_a_lists = Arc::new(AtomicUsize::new(0));
        let provider_b_lists = Arc::new(AtomicUsize::new(0));

        struct VersionedProvider {
            prefix: &'static str,
            version: u64,
            list_calls: Arc<AtomicUsize>,
        }
        impl Handler for VersionedProvider {
            fn call(
                &self,
                method: String,
                input: Value,
                _context: maka_host_runtime::application::Context,
            ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
                let prefix = self.prefix;
                let version = self.version;
                let list_calls = self.list_calls.clone();
                Box::pin(async move {
                    match method.as_str() {
                        "listTools" => {
                            list_calls.fetch_add(1, AtomicOrdering::SeqCst);
                            let mut tools = vec![ProvidedTool {
                                name: format!("{prefix}Tool"),
                                description: format!("{prefix} v{version}"),
                                input_schema: json!({"type": "object"}),
                                nestable: true,
                                parallel: true,
                                presentation: None,
                            }];
                            if prefix == "Alpha" && version >= 2 {
                                tools.push(ProvidedTool {
                                    name: "AlphaBadSchema".into(),
                                    description: "malformed schema must not kill watcher".into(),
                                    input_schema: json!("not-an-object-or-bool"),
                                    nestable: true,
                                    parallel: true,
                                    presentation: None,
                                });
                                tools.push(ProvidedTool {
                                    name: "AlphaExtra".into(),
                                    description: "added in v2".into(),
                                    input_schema: json!({"type": "object"}),
                                    nestable: true,
                                    parallel: true,
                                    presentation: None,
                                });
                            }
                            Ok(HandlerValue::Json(
                                serde_json::to_value(ListToolsOutput { tools }).unwrap(),
                            ))
                        }
                        "callTool" => {
                            let req: CallToolInput = serde_json::from_value(input).unwrap();
                            Ok(HandlerValue::Json(
                                serde_json::to_value(CallToolOutput {
                                    content: json!({
                                        "tool": req.name,
                                        "provider": prefix,
                                        "version": version,
                                    }),
                                    is_error: false,
                                    images: Vec::new(),
                                })
                                .unwrap(),
                            ))
                        }
                        other => Err(HandlerError::from(format!("unexpected method {other}"))),
                    }
                })
            }
        }

        let provider_contract = contract();
        let make_provider_decl = |impl_name: &str| Declaration {
            host: Some(EntryDeclaration {
                implementation: Implementation::Native {
                    implementation: impl_name.into(),
                },
                configuration: json!({
                    "type": "object",
                    "properties": { "version": { "type": "integer" } }
                })
                .into(),
                imports: BTreeMap::new(),
                exports: BTreeMap::from([(
                    "tools".into(),
                    Export {
                        contract: provider_contract.clone(),
                        availability: Availability::Required,
                    },
                )]),
            }),
            hosts: BTreeMap::new(),
            ui: None,
            composition: None,
        };

        let consumer_pkg = make_pkg(
            "test.consumer",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.consumer.hotreload".into(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::from([(
                        IMPORT.into(),
                        Import {
                            contract: provider_contract.clone(),
                            cardinality: Cardinality::Dynamic { max: 32 },
                        },
                    )]),
                    exports: BTreeMap::new(),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );
        let alpha_pkg = make_pkg("test.alpha", make_provider_decl("test.alpha.hotreload"));
        let beta_pkg = make_pkg("test.beta", make_provider_decl("test.beta.hotreload"));

        let (tx, rx) = oneshot::channel::<NativeServices>();
        let tx = Arc::new(std::sync::Mutex::new(Some(tx)));
        let opens_for_factory = consumer_opens.clone();
        let mut native = NativeRegistry::default();
        native
            .insert(
                "test.consumer.hotreload".into(),
                Arc::new(move |ctx, _| {
                    let tx = tx.clone();
                    let opens = opens_for_factory.clone();
                    Box::pin(async move {
                        opens.fetch_add(1, AtomicOrdering::SeqCst);
                        if let Some(sender) = tx.lock().unwrap().take() {
                            let _ = sender.send(ctx.services());
                        }
                        NativeActivation {
                            exports: Ok(BTreeMap::new()),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();

        let alpha_lists = provider_a_lists.clone();
        let alpha_contract = provider_contract.clone();
        native
            .insert(
                "test.alpha.hotreload".into(),
                Arc::new(move |_, configuration| {
                    let lists = alpha_lists.clone();
                    let contract = alpha_contract.clone();
                    Box::pin(async move {
                        let version = configuration
                            .get("version")
                            .and_then(Value::as_u64)
                            .unwrap_or(1);
                        let handler: Arc<dyn Handler> = Arc::new(VersionedProvider {
                            prefix: "Alpha",
                            version,
                            list_calls: lists,
                        });
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "tools".into(),
                                Published {
                                    contract,
                                    value: handler,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();

        let beta_lists = provider_b_lists.clone();
        let beta_contract = provider_contract.clone();
        native
            .insert(
                "test.beta.hotreload".into(),
                Arc::new(move |_, configuration| {
                    let lists = beta_lists.clone();
                    let contract = beta_contract.clone();
                    Box::pin(async move {
                        let version = configuration
                            .get("version")
                            .and_then(Value::as_u64)
                            .unwrap_or(1);
                        let handler: Arc<dyn Handler> = Arc::new(VersionedProvider {
                            prefix: "Beta",
                            version,
                            list_calls: lists,
                        });
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "tools".into(),
                                Published {
                                    contract,
                                    value: handler,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();

        let deployment = Uuid::new_v4();
        let consumer_key = Uuid::new_v4();
        let alpha_key = Uuid::new_v4();
        let beta_key = Uuid::new_v4();

        let make_composition = |alpha_version: Option<u64>| {
            let mut instances = serde_json::Map::new();
            let mut bindings = vec![json!({
                "kind": "instance",
                "path": ["beta"],
                "export": "tools"
            })];
            instances.insert(
                "beta".into(),
                json!({
                    "key": beta_key,
                    "package": { "source": "pinned", "package": beta_pkg.application_ref() },
                    "usePackage": "host",
                    "configuration": { "values": { "version": 1 } }
                }),
            );
            if let Some(version) = alpha_version {
                bindings.push(json!({
                    "kind": "instance",
                    "path": ["alpha"],
                    "export": "tools"
                }));
                instances.insert(
                    "alpha".into(),
                    json!({
                        "key": alpha_key,
                        "package": { "source": "pinned", "package": alpha_pkg.application_ref() },
                        "usePackage": "host",
                        "configuration": { "values": { "version": version } }
                    }),
                );
            }
            instances.insert(
                "consumer".into(),
                json!({
                    "key": consumer_key,
                    "package": { "source": "pinned", "package": consumer_pkg.application_ref() },
                    "usePackage": "host",
                    "bindings": {
                        "toolProviders": bindings
                    }
                }),
            );
            serde_json::from_value(json!({ "instances": instances })).unwrap()
        };

        let rev1 = store
            .commit_application(
                deployment,
                0,
                make_composition(Some(1)),
                vec![],
                vec![alpha_pkg.clone(), beta_pkg.clone(), consumer_pkg.clone()],
            )
            .await
            .unwrap();
        let loaded = store.load_application(deployment).await.unwrap().unwrap();
        let policy = Arc::new(PeerPolicy::default());
        let app =
            Application::start_loaded(store.clone(), loaded, native, policy.issuer(), policy, None)
                .unwrap();
        app.ready().await.unwrap();

        let services = rx.await.unwrap();
        let base_catalog = crate::tools::Declarations::from_catalog(
            maka_tools::ToolCatalog::new(std::iter::empty()).unwrap(),
        );
        let workers = TaskTracker::new();
        let stop = CancellationToken::new();
        let registry = Registry::start_with_timeout(
            services.clone(),
            &base_catalog,
            &workers,
            stop.clone(),
            Duration::from_secs(2),
        );

        let wait_for = |predicate: Box<dyn Fn(&Snapshot) -> bool>| {
            let registry = registry.clone();
            async move {
                let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
                loop {
                    let snap = registry.snapshot();
                    if predicate(&snap) {
                        return snap;
                    }
                    assert!(
                        tokio::time::Instant::now() < deadline,
                        "timed out waiting for expected tool provider snapshot; got {:?}",
                        snap.definitions.iter().map(|d| &d.name).collect::<Vec<_>>()
                    );
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
        };

        // Phase 1: Initial deployment discovers Alpha v1 + Beta v1.
        let _snap1 = wait_for(Box::new(|snap| {
            snap.bindings.contains_key("AlphaTool") && snap.bindings.contains_key("BetaTool")
        }))
        .await;
        assert_eq!(consumer_opens.load(AtomicOrdering::SeqCst), 1);
        assert_eq!(provider_a_lists.load(AtomicOrdering::SeqCst), 1);
        assert_eq!(provider_b_lists.load(AtomicOrdering::SeqCst), 1);

        let call_tool = |name: &str, op_id: &str| {
            let registry = registry.clone();
            let services = services.clone();
            let name = name.to_owned();
            let op_id = op_id.to_owned();
            async move {
                let binding = registry.snapshot().bindings[&name].binding.clone();
                let execution = ExecutionIdentity {
                    session_id: "session-hot".into(),
                    turn_id: "turn-1".into(),
                    run_id: RunId::new(),
                };
                let req = services
                    .request(
                        maka_capabilities::call::Identity::Agent {
                            execution: execution.clone(),
                            operation_id: Some(op_id),
                        },
                        CancellationToken::new(),
                    )
                    .unwrap()
                    .with_sandbox_floor(&Sandbox::Disabled)
                    .unwrap();
                dispatch_call(
                    req,
                    binding,
                    CallToolInput {
                        name,
                        arguments: json!({}),
                        session_id: "session-hot".into(),
                        workspace_path: None,
                    },
                    Uuid::new_v4(),
                )
                .await
                .unwrap()
                .into_durable("call", std::time::SystemTime::now(), &execution)
                .unwrap()
            }
        };

        let out_v1 = call_tool("AlphaTool", "op-v1").await;
        assert_eq!(
            out_v1.projection,
            DurableToolProjection::Json {
                value: json!({ "tool": "AlphaTool", "provider": "Alpha", "version": 1 })
            }
        );

        // Phase 2: Hot-upgrade Alpha v1 -> v2. Consumer MUST NOT retire, Beta MUST NOT re-list.
        let rev2 = store
            .commit_application(
                deployment,
                rev1.revision,
                make_composition(Some(2)),
                vec![],
                vec![alpha_pkg.clone(), beta_pkg.clone(), consumer_pkg.clone()],
            )
            .await
            .unwrap();
        app.adopt_committed(rev2.clone()).await.unwrap();
        app.ready().await.unwrap();

        let snap2 = wait_for(Box::new(|snap| {
            snap.bindings.contains_key("AlphaTool")
                && snap.bindings.contains_key("AlphaExtra")
                && snap.bindings.contains_key("BetaTool")
        }))
        .await;
        assert!(
            !snap2.bindings.contains_key("AlphaBadSchema"),
            "malformed non-object/non-bool schema must be skipped without killing watcher"
        );
        // Colliding MCP tool in base catalog must NOT be overwritten by Registry::for_run.
        let mcp_def = ToolDefinition {
            provider: None,
            name: "AlphaTool".into(),
            description: "MCP owned AlphaTool".into(),
            input_schema: json!({"type": "object"}),
            output_schema: None,
            freeform: None,
        };
        let mcp_catalog = maka_tools::ToolCatalog::new(std::iter::once(ToolRegistration {
            definition: mcp_def,
            nesting: ToolNesting::Nestable,
            semantics: ToolSemantics::Parallel,
            handler: ToolHandler::Declaration("AlphaTool".into()),
        }))
        .unwrap();
        let mut selected = BTreeMap::new();
        selected.insert("AlphaTool".into(), Some("mcp:project-server".into()));
        selected.insert(
            "AlphaExtra".into(),
            Some(snap2.bindings["AlphaExtra"].provider_identity.clone()),
        );
        let picked = Registry::select_bindings_for_run(&snap2, &selected, &mcp_catalog);
        assert_eq!(
            picked
                .iter()
                .map(|b| b.tool_name.as_str())
                .collect::<Vec<_>>(),
            vec!["AlphaExtra"],
            "for_run must skip MCP-colliding AlphaTool and only select non-colliding AlphaExtra"
        );
        let merged = mcp_catalog
            .with_rebound_from(
                snap2.declarations.as_catalog(),
                picked.into_iter().map(|b| {
                    (
                        b.tool_name.clone(),
                        ToolHandler::Declaration(b.tool_name.clone()),
                    )
                }),
            )
            .unwrap();
        let alpha_after = merged
            .definitions()
            .find(|d| d.name == "AlphaTool")
            .unwrap();
        assert_eq!(
            alpha_after.description, "MCP owned AlphaTool",
            "for_run must not overwrite an existing MCP tool with a colliding plugin tool"
        );
        assert!(merged.contains("AlphaExtra"));
        assert_eq!(
            consumer_opens.load(AtomicOrdering::SeqCst),
            1,
            "upgrading a dynamic tool provider must never retire the consumer"
        );
        assert_eq!(provider_a_lists.load(AtomicOrdering::SeqCst), 2);
        assert_eq!(
            provider_b_lists.load(AtomicOrdering::SeqCst),
            1,
            "unchanged sibling provider must not re-run listTools"
        );

        let out_v2 = call_tool("AlphaTool", "op-v2").await;
        assert_eq!(
            out_v2.projection,
            DurableToolProjection::Json {
                value: json!({ "tool": "AlphaTool", "provider": "Alpha", "version": 2 })
            }
        );

        // Phase 3: Remove Alpha. Its tools vanish immediately; consumer still does not retire.
        let rev3 = store
            .commit_application(
                deployment,
                rev2.revision,
                make_composition(None),
                vec![],
                vec![beta_pkg.clone(), consumer_pkg.clone()],
            )
            .await
            .unwrap();
        app.adopt_committed(rev3).await.unwrap();
        app.ready().await.unwrap();

        let _snap3 = wait_for(Box::new(|snap| {
            !snap.bindings.contains_key("AlphaTool")
                && !snap.bindings.contains_key("AlphaExtra")
                && snap.bindings.contains_key("BetaTool")
        }))
        .await;
        assert_eq!(
            consumer_opens.load(AtomicOrdering::SeqCst),
            1,
            "removing a dynamic tool provider must never retire the consumer"
        );
        assert_eq!(provider_b_lists.load(AtomicOrdering::SeqCst), 1);

        stop.cancel();
        workers.close();
        workers.wait().await;
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn registry_start_is_nonblocking_and_wait_initial_ready_synchronizes_slow_provider_and_shutdown()
     {
        use maka_host_runtime::application::{
            Application, NativeActivation, NativeRegistry,
            transport::{PeerPolicy, with_gateway},
        };
        use maka_plugin_core::{
            composition::Input,
            contract::{Availability, Cardinality, Export, Import},
            package::{Declaration, EntryDeclaration, Implementation},
        };
        use tokio::sync::Notify;

        struct SlowProviderHandler {
            entered: Arc<Notify>,
            release: Arc<Notify>,
        }
        impl maka_host_runtime::application::Handler for SlowProviderHandler {
            fn call(
                &self,
                method: String,
                _input: Value,
                context: maka_host_runtime::application::Context,
            ) -> futures_util::future::BoxFuture<
                'static,
                maka_host_runtime::application::HandlerResult,
            > {
                let entered = self.entered.clone();
                let release = self.release.clone();
                Box::pin(async move {
                    if method == "listTools" {
                        entered.notify_one();
                        tokio::select! {
                            _ = context.scope().cancellation.cancelled() => {
                                return Err(maka_host_runtime::application::HandlerError::from(
                                    "cancelled".to_owned(),
                                ));
                            }
                            _ = release.notified() => {}
                        }
                        return Ok(maka_host_runtime::application::HandlerValue::Json(
                            serde_json::json!({
                                "tools": [{
                                    "name": "SlowTool",
                                    "description": "Loaded after startup",
                                    "inputSchema": { "type": "object" }
                                }]
                            }),
                        ));
                    }
                    Ok(maka_host_runtime::application::HandlerValue::Json(
                        serde_json::json!({ "content": {}, "isError": false }),
                    ))
                })
            }
        }

        let provider_pkg = make_pkg(
            "test.slow.toolprovider",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.slow.toolprovider".into(),
                    },
                    configuration: serde_json::json!({ "type": "object" }).into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        "tools".into(),
                        Export {
                            contract: maka_agent_api::tool_provider::contract(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );
        let consumer_pkg = make_pkg(
            "test.slow.consumer",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.slow.consumer".into(),
                    },
                    configuration: serde_json::json!({ "type": "object" }).into(),
                    imports: BTreeMap::from([(
                        "toolProviders".into(),
                        Import {
                            contract: maka_agent_api::tool_provider::contract(),
                            cardinality: Cardinality::Dynamic { max: 8 },
                        },
                    )]),
                    exports: BTreeMap::new(),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );

        let list_entered = Arc::new(Notify::new());
        let list_release = Arc::new(Notify::new());
        let (services_tx, services_rx) = tokio::sync::oneshot::channel();
        let services_tx = Arc::new(std::sync::Mutex::new(Some(services_tx)));

        let mut native = NativeRegistry::default();
        let entered_for_provider = list_entered.clone();
        let release_for_provider = list_release.clone();
        native
            .insert(
                "test.slow.toolprovider".into(),
                Arc::new(move |_ctx, _cfg| {
                    let entered = entered_for_provider.clone();
                    let release = release_for_provider.clone();
                    Box::pin(async move {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "tools".into(),
                                maka_plugin_core::runtime::Published {
                                    contract: maka_agent_api::tool_provider::contract(),
                                    value: Arc::new(SlowProviderHandler { entered, release })
                                        as Arc<dyn maka_host_runtime::application::Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();
        let tx_for_consumer = services_tx.clone();
        native
            .insert(
                "test.slow.consumer".into(),
                Arc::new(move |ctx, _cfg| {
                    let tx = tx_for_consumer.clone();
                    Box::pin(async move {
                        if let Some(tx) = tx.lock().unwrap().take() {
                            let _ = tx.send(ctx.services().clone());
                        }
                        NativeActivation {
                            exports: Ok(BTreeMap::new()),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();

        let input: Input = serde_json::from_value(serde_json::json!({
            "instances": {
                "provider": {
                    "key": Uuid::new_v4(),
                    "package": { "source": "pinned", "package": provider_pkg.application_ref() },
                    "usePackage": "host"
                },
                "consumer": {
                    "key": Uuid::new_v4(),
                    "package": { "source": "pinned", "package": consumer_pkg.application_ref() },
                    "usePackage": "host",
                    "bindings": {
                        "toolProviders": [{ "kind": "instance", "path": ["provider"], "export": "tools" }]
                    }
                }
            }
        }))
        .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let root = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());
        let deployment = Uuid::new_v4();
        store
            .commit_application(
                deployment,
                0,
                input,
                vec![],
                vec![provider_pkg, consumer_pkg],
            )
            .await
            .unwrap();
        let policy = Arc::new(PeerPolicy::default());
        let app = Application::start_from_store(
            store.clone(),
            deployment,
            with_gateway(native).unwrap(),
            policy.issuer(),
            policy,
            None,
        )
        .await
        .unwrap();
        app.ready().await.unwrap();
        let services = services_rx.await.unwrap();

        let base_catalog = crate::tools::Declarations::from_catalog(
            maka_tools::ToolCatalog::new(std::iter::empty()).unwrap(),
        );
        let workers = TaskTracker::new();
        let stop = CancellationToken::new();

        let registry = Registry::start_with_timeout(
            services.clone(),
            &base_catalog,
            &workers,
            stop.clone(),
            Duration::from_secs(10),
        );

        tokio::time::timeout(Duration::from_secs(2), list_entered.notified())
            .await
            .expect("background discovery must start promptly");
        assert!(!registry.contains("SlowTool"));

        let barrier_registry = registry.clone();
        let barrier = tokio::spawn(async move {
            barrier_registry.wait_initial_ready().await;
            barrier_registry.contains("SlowTool")
        });
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        assert!(!barrier.is_finished());

        list_release.notify_one();
        let found = tokio::time::timeout(Duration::from_secs(2), barrier)
            .await
            .expect("ready barrier must unblock once initial discovery completes")
            .unwrap();
        assert!(
            found,
            "SlowTool must be visible immediately after ready barrier"
        );

        stop.cancel();
        workers.close();
        workers.wait().await;

        let stop2 = CancellationToken::new();
        let workers2 = TaskTracker::new();
        let registry2 = Registry::start_with_timeout(
            services.clone(),
            &base_catalog,
            &workers2,
            stop2.clone(),
            Duration::from_secs(10),
        );
        tokio::time::timeout(Duration::from_secs(2), list_entered.notified())
            .await
            .unwrap();
        let wait_task = tokio::spawn({
            let registry2 = registry2.clone();
            async move { registry2.wait_initial_ready().await }
        });
        stop2.cancel();
        tokio::time::timeout(Duration::from_secs(2), wait_task)
            .await
            .expect("wait_initial_ready must unblock promptly on shutdown")
            .unwrap();
        workers2.close();
        tokio::time::timeout(Duration::from_secs(2), workers2.wait())
            .await
            .expect("discovery background task must exit promptly on shutdown");

        app.shutdown().await.unwrap();

        let stop3 = CancellationToken::new();
        let workers3 = TaskTracker::new();
        let registry3 = Registry::start_with_timeout(
            services,
            &base_catalog,
            &workers3,
            stop3.clone(),
            Duration::from_secs(10),
        );
        tokio::time::timeout(Duration::from_secs(2), registry3.wait_initial_ready())
            .await
            .expect("retired consumer must release ready barrier without spinning");
        workers3.close();
        tokio::time::timeout(Duration::from_secs(2), workers3.wait())
            .await
            .expect("discovery task must exit when consumer activation is unavailable");

        store.drain().await;
    }

    #[tokio::test]
    async fn wait_initial_ready_bounds_stuck_settling_provider_and_hot_loads_after_late_activation()
    {
        use maka_host_runtime::application::transport::GATEWAY;
        use maka_plugin_core::{
            composition::Input,
            contract::{Availability, Cardinality, Export, Import},
            package::{Declaration, EntryDeclaration, Implementation},
        };
        use tokio::sync::Notify;

        struct LateToolHandler;
        impl Handler for LateToolHandler {
            fn call(
                &self,
                method: String,
                _input: Value,
                _context: maka_host_runtime::application::Context,
            ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
                Box::pin(async move {
                    if method == "listTools" {
                        return Ok(HandlerValue::Json(serde_json::json!({
                            "tools": [{
                                "name": "LateTool",
                                "description": "Activated after initial readiness timeout",
                                "inputSchema": { "type": "object" }
                            }]
                        })));
                    }
                    Ok(HandlerValue::Json(
                        serde_json::json!({ "content": {}, "isError": false }),
                    ))
                })
            }
        }

        let ping_contract = Contract {
            name: "test.SettlingPing".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::from([(
                    "ping".into(),
                    maka_plugin_core::contract::Method {
                        mode: maka_plugin_core::contract::MethodMode::Query,
                        input: serde_json::json!({ "type": "object" }).into(),
                        output: serde_json::json!({ "type": "object" }).into(),
                        progress: None,
                        resources: BTreeMap::new(),
                    },
                )]),
            },
        };

        let provider_pkg = make_pkg(
            "test.late.toolprovider",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.late.toolprovider".into(),
                    },
                    configuration: serde_json::json!({ "type": "object" }).into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        "tools".into(),
                        Export {
                            contract: contract(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );
        let consumer_pkg = make_pkg(
            "test.late.consumer",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.late.consumer".into(),
                    },
                    configuration: serde_json::json!({ "type": "object" }).into(),
                    imports: BTreeMap::from([(
                        "toolProviders".into(),
                        Import {
                            contract: contract(),
                            cardinality: Cardinality::Dynamic { max: 8 },
                        },
                    )]),
                    exports: BTreeMap::from([(
                        "svc".into(),
                        Export {
                            contract: ping_contract.clone(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );
        let gateway_pkg = make_pkg(
            "test.late.gateway",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: GATEWAY.into(),
                    },
                    configuration: serde_json::json!({ "type": "object" }).into(),
                    imports: BTreeMap::from([(
                        "svc".into(),
                        Import {
                            contract: ping_contract.clone(),
                            cardinality: Cardinality::One,
                        },
                    )]),
                    exports: BTreeMap::new(),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );

        let activate_release = Arc::new(Notify::new());
        let (services_tx, services_rx) = tokio::sync::oneshot::channel();
        let services_tx = Arc::new(std::sync::Mutex::new(Some(services_tx)));

        struct NoopPing;
        impl Handler for NoopPing {
            fn call(
                &self,
                _method: String,
                _input: Value,
                _context: maka_host_runtime::application::Context,
            ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
                Box::pin(async { Ok(HandlerValue::Json(serde_json::json!({}))) })
            }
        }

        let mut native = NativeRegistry::default();
        let release_for_provider = activate_release.clone();
        native
            .insert(
                "test.late.toolprovider".into(),
                Arc::new(move |_ctx, _cfg| {
                    let release = release_for_provider.clone();
                    Box::pin(async move {
                        release.notified().await;
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "tools".into(),
                                maka_plugin_core::runtime::Published {
                                    contract: contract(),
                                    value: Arc::new(LateToolHandler) as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();
        let tx_for_consumer = services_tx.clone();
        let ping_for_consumer = ping_contract.clone();
        native
            .insert(
                "test.late.consumer".into(),
                Arc::new(move |ctx, _cfg| {
                    let tx = tx_for_consumer.clone();
                    let ping = ping_for_consumer.clone();
                    Box::pin(async move {
                        if let Some(tx) = tx.lock().unwrap().take() {
                            let _ = tx.send(ctx.services().clone());
                        }
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "svc".into(),
                                maka_plugin_core::runtime::Published {
                                    contract: ping,
                                    value: Arc::new(NoopPing) as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let root = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());
        let gateway_key = Uuid::new_v4();
        let deployment = Uuid::new_v4();
        let input: Input = serde_json::from_value(serde_json::json!({
            "instances": {
                "provider": {
                    "key": Uuid::new_v4(),
                    "package": { "source": "pinned", "package": provider_pkg.application_ref() },
                    "usePackage": "host"
                },
                "consumer": {
                    "key": Uuid::new_v4(),
                    "package": { "source": "pinned", "package": consumer_pkg.application_ref() },
                    "usePackage": "host",
                    "bindings": {
                        "toolProviders": [{ "kind": "instance", "path": ["provider"], "export": "tools" }]
                    }
                },
                "gateway": {
                    "key": gateway_key,
                    "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                    "usePackage": "host",
                    "bindings": {
                        "svc": [{ "kind": "instance", "path": ["consumer"], "export": "svc" }]
                    }
                }
            }
        }))
        .unwrap();
        let source = store
            .commit_application(
                deployment,
                0,
                input,
                vec![],
                vec![provider_pkg, consumer_pkg, gateway_pkg],
            )
            .await
            .unwrap();
        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(serde_json::json!({
                "svc": {
                    "consumer": [gateway_key],
                    "import": "svc",
                    "grant": { "methods": ["ping"], "recovery": false }
                }
            }))
            .unwrap(),
            product_methods: Default::default(),
        };
        store
            .select_committed_application_launch(
                source,
                serde_json::to_value(&configuration).unwrap(),
            )
            .await
            .unwrap();

        let host = Host::open_with_options(
            store.clone(),
            deployment,
            native,
            None,
            configuration,
            Options {
                lifecycle_mode: LifecycleMode::Ephemeral,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let services = services_rx.await.unwrap();
        assert!(
            services
                .watch_dynamic_imports()
                .borrow()
                .is_settling(IMPORT)
        );

        let base_catalog = crate::tools::Declarations::from_catalog(
            maka_tools::ToolCatalog::new(std::iter::empty()).unwrap(),
        );
        let workers = TaskTracker::new();
        let stop = CancellationToken::new();
        let registry = Registry::start_with_timeout(
            services,
            &base_catalog,
            &workers,
            stop.clone(),
            Duration::from_millis(120),
        );

        tokio::time::timeout(Duration::from_secs(2), registry.wait_initial_ready())
            .await
            .expect("stuck settling provider must not hang wait_initial_ready past timeout");
        assert!(!registry.contains("LateTool"));

        activate_release.notify_one();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while !registry.contains("LateTool") {
            assert!(
                tokio::time::Instant::now() < deadline,
                "late-activating provider must still hot-load after initial readiness timeout"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        stop.cancel();
        workers.close();
        workers.wait().await;
        host.shutdown().await.unwrap();
        store.drain().await;
    }

    #[tokio::test]
    async fn removed_provider_during_initial_settling_is_pruned_from_snapshot() {
        use maka_host_runtime::application::Application;
        use maka_plugin_core::{
            composition::Input,
            contract::{Availability, Cardinality, Export, Import},
            package::{Declaration, EntryDeclaration, Implementation},
        };
        use tokio::sync::Notify;

        struct NamedToolHandler(&'static str);
        impl Handler for NamedToolHandler {
            fn call(
                &self,
                method: String,
                _input: Value,
                _context: maka_host_runtime::application::Context,
            ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
                let name = self.0;
                Box::pin(async move {
                    if method == "listTools" {
                        return Ok(HandlerValue::Json(serde_json::json!({
                            "tools": [{
                                "name": name,
                                "description": "tool",
                                "inputSchema": { "type": "object" }
                            }]
                        })));
                    }
                    Ok(HandlerValue::Json(
                        serde_json::json!({ "content": {}, "isError": false }),
                    ))
                })
            }
        }

        let provider_a_pkg = make_pkg(
            "test.prune.provider.a",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.prune.provider.a".into(),
                    },
                    configuration: serde_json::json!({ "type": "object" }).into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        "tools".into(),
                        Export {
                            contract: contract(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );
        let provider_b_pkg = make_pkg(
            "test.prune.provider.b",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.prune.provider.b".into(),
                    },
                    configuration: serde_json::json!({ "type": "object" }).into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        "tools".into(),
                        Export {
                            contract: contract(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );
        let consumer_pkg = make_pkg(
            "test.prune.consumer",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.prune.consumer".into(),
                    },
                    configuration: serde_json::json!({ "type": "object" }).into(),
                    imports: BTreeMap::from([(
                        "toolProviders".into(),
                        Import {
                            contract: contract(),
                            cardinality: Cardinality::Dynamic { max: 8 },
                        },
                    )]),
                    exports: BTreeMap::new(),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );

        let b_release = Arc::new(Notify::new());
        let (services_tx, services_rx) = tokio::sync::oneshot::channel();
        let services_tx = Arc::new(std::sync::Mutex::new(Some(services_tx)));

        let mut native = NativeRegistry::default();
        native
            .insert(
                "test.prune.provider.a".into(),
                Arc::new(move |_ctx, _cfg| {
                    Box::pin(async move {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "tools".into(),
                                maka_plugin_core::runtime::Published {
                                    contract: contract(),
                                    value: Arc::new(NamedToolHandler("ToolA")) as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();
        let b_release_for_provider = b_release.clone();
        native
            .insert(
                "test.prune.provider.b".into(),
                Arc::new(move |_ctx, _cfg| {
                    let release = b_release_for_provider.clone();
                    Box::pin(async move {
                        release.notified().await;
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "tools".into(),
                                maka_plugin_core::runtime::Published {
                                    contract: contract(),
                                    value: Arc::new(NamedToolHandler("ToolB")) as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();
        let tx_for_consumer = services_tx.clone();
        native
            .insert(
                "test.prune.consumer".into(),
                Arc::new(move |ctx, _cfg| {
                    let tx = tx_for_consumer.clone();
                    Box::pin(async move {
                        if let Some(tx) = tx.lock().unwrap().take() {
                            let _ = tx.send(ctx.services().clone());
                        }
                        NativeActivation {
                            exports: Ok(BTreeMap::new()),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let root = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());
        let consumer_key = Uuid::new_v4();
        let provider_a_key = Uuid::new_v4();
        let provider_b_key = Uuid::new_v4();
        let deployment = Uuid::new_v4();
        let input_v1: Input = serde_json::from_value(serde_json::json!({
            "instances": {
                "provider_a": {
                    "key": provider_a_key,
                    "package": { "source": "pinned", "package": provider_a_pkg.application_ref() },
                    "usePackage": "host"
                },
                "provider_b": {
                    "key": provider_b_key,
                    "package": { "source": "pinned", "package": provider_b_pkg.application_ref() },
                    "usePackage": "host"
                },
                "consumer": {
                    "key": consumer_key,
                    "package": { "source": "pinned", "package": consumer_pkg.application_ref() },
                    "usePackage": "host",
                    "bindings": {
                        "toolProviders": [
                            { "kind": "instance", "path": ["provider_a"], "export": "tools" },
                            { "kind": "instance", "path": ["provider_b"], "export": "tools" }
                        ]
                    }
                }
            }
        }))
        .unwrap();
        store
            .commit_application(
                deployment,
                0,
                input_v1,
                vec![],
                vec![
                    provider_a_pkg.clone(),
                    provider_b_pkg.clone(),
                    consumer_pkg.clone(),
                ],
            )
            .await
            .unwrap();

        let loaded = store.load_application(deployment).await.unwrap().unwrap();
        let policy = Arc::new(maka_host_runtime::application::transport::PeerPolicy::default());
        let application =
            Application::start_loaded(store.clone(), loaded, native, policy.issuer(), policy, None)
                .unwrap();
        let services = services_rx.await.unwrap();

        let base_catalog = crate::tools::Declarations::from_catalog(
            maka_tools::ToolCatalog::new(std::iter::empty()).unwrap(),
        );
        let workers = TaskTracker::new();
        let stop = CancellationToken::new();
        let registry = Registry::start_with_timeout(
            services,
            &base_catalog,
            &workers,
            stop.clone(),
            Duration::from_secs(5),
        );

        let discovered_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while !registry.contains("ToolA") {
            assert!(tokio::time::Instant::now() < discovered_deadline);
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        let input_v2: Input = serde_json::from_value(serde_json::json!({
            "instances": {
                "provider_a": {
                    "key": provider_a_key,
                    "disabled": true,
                    "package": { "source": "pinned", "package": provider_a_pkg.application_ref() },
                    "usePackage": "host"
                },
                "provider_b": {
                    "key": provider_b_key,
                    "disabled": true,
                    "package": { "source": "pinned", "package": provider_b_pkg.application_ref() },
                    "usePackage": "host"
                },
                "consumer": {
                    "key": consumer_key,
                    "package": { "source": "pinned", "package": consumer_pkg.application_ref() },
                    "usePackage": "host",
                    "bindings": {
                        "toolProviders": [
                            { "kind": "instance", "path": ["provider_a"], "export": "tools" },
                            { "kind": "instance", "path": ["provider_b"], "export": "tools" }
                        ]
                    }
                }
            }
        }))
        .unwrap();
        let rev2 = store
            .commit_application(
                deployment,
                1,
                input_v2,
                vec![],
                vec![provider_a_pkg, provider_b_pkg, consumer_pkg],
            )
            .await
            .unwrap();
        b_release.notify_one();
        application.adopt_committed(rev2).await.unwrap();

        tokio::time::timeout(Duration::from_secs(3), registry.wait_initial_ready())
            .await
            .expect("initial readiness must settle after disabled providers retire");
        assert!(
            !registry.contains("ToolA"),
            "removed provider tool must not remain stale in snapshot after initial settling"
        );

        stop.cancel();
        workers.close();
        workers.wait().await;
        application.shutdown().await.unwrap();
        store.drain().await;
    }

    #[tokio::test]
    async fn wait_initial_ready_respects_single_timeout_cap_when_list_tools_stalls() {
        use maka_host_runtime::application::Application;
        use maka_plugin_core::{
            composition::Input,
            contract::{Availability, Cardinality, Export, Import},
            package::{Declaration, EntryDeclaration, Implementation},
        };
        use tokio::sync::Notify;

        struct StalledListHandler {
            entered: Arc<Notify>,
            release: Arc<Notify>,
        }
        impl Handler for StalledListHandler {
            fn call(
                &self,
                method: String,
                _input: Value,
                _context: maka_host_runtime::application::Context,
            ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
                let entered = self.entered.clone();
                let release = self.release.clone();
                Box::pin(async move {
                    if method == "listTools" {
                        entered.notify_one();
                        release.notified().await;
                        return Ok(HandlerValue::Json(serde_json::json!({
                            "tools": [{
                                "name": "StalledListTool",
                                "description": "slow listTools tool",
                                "inputSchema": { "type": "object" }
                            }]
                        })));
                    }
                    Ok(HandlerValue::Json(
                        serde_json::json!({ "content": {}, "isError": false }),
                    ))
                })
            }
        }

        let provider_pkg = make_pkg(
            "test.cap.provider",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.cap.provider".into(),
                    },
                    configuration: serde_json::json!({ "type": "object" }).into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        "tools".into(),
                        Export {
                            contract: contract(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );
        let consumer_pkg = make_pkg(
            "test.cap.consumer",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.cap.consumer".into(),
                    },
                    configuration: serde_json::json!({ "type": "object" }).into(),
                    imports: BTreeMap::from([(
                        "toolProviders".into(),
                        Import {
                            contract: contract(),
                            cardinality: Cardinality::Dynamic { max: 8 },
                        },
                    )]),
                    exports: BTreeMap::new(),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );

        let activate_release = Arc::new(Notify::new());
        let list_entered = Arc::new(Notify::new());
        let list_release = Arc::new(Notify::new());
        let (services_tx, services_rx) = tokio::sync::oneshot::channel();
        let services_tx = Arc::new(std::sync::Mutex::new(Some(services_tx)));

        let mut native = NativeRegistry::default();
        let activate_for_provider = activate_release.clone();
        let entered_for_provider = list_entered.clone();
        let release_for_provider = list_release.clone();
        native
            .insert(
                "test.cap.provider".into(),
                Arc::new(move |_ctx, _cfg| {
                    let activate = activate_for_provider.clone();
                    let entered = entered_for_provider.clone();
                    let release = release_for_provider.clone();
                    Box::pin(async move {
                        activate.notified().await;
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "tools".into(),
                                maka_plugin_core::runtime::Published {
                                    contract: contract(),
                                    value: Arc::new(StalledListHandler { entered, release })
                                        as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();
        let tx_for_consumer = services_tx.clone();
        native
            .insert(
                "test.cap.consumer".into(),
                Arc::new(move |ctx, _cfg| {
                    let tx = tx_for_consumer.clone();
                    Box::pin(async move {
                        if let Some(tx) = tx.lock().unwrap().take() {
                            let _ = tx.send(ctx.services().clone());
                        }
                        NativeActivation {
                            exports: Ok(BTreeMap::new()),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let root = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());
        let deployment = Uuid::new_v4();
        let input: Input = serde_json::from_value(serde_json::json!({
            "instances": {
                "provider": {
                    "key": Uuid::new_v4(),
                    "package": { "source": "pinned", "package": provider_pkg.application_ref() },
                    "usePackage": "host"
                },
                "consumer": {
                    "key": Uuid::new_v4(),
                    "package": { "source": "pinned", "package": consumer_pkg.application_ref() },
                    "usePackage": "host",
                    "bindings": {
                        "toolProviders": [{ "kind": "instance", "path": ["provider"], "export": "tools" }]
                    }
                }
            }
        }))
        .unwrap();
        store
            .commit_application(
                deployment,
                0,
                input,
                vec![],
                vec![provider_pkg, consumer_pkg],
            )
            .await
            .unwrap();

        let loaded = store.load_application(deployment).await.unwrap().unwrap();
        let policy = Arc::new(maka_host_runtime::application::transport::PeerPolicy::default());
        let application =
            Application::start_loaded(store.clone(), loaded, native, policy.issuer(), policy, None)
                .unwrap();
        let services = services_rx.await.unwrap();

        let base_catalog = crate::tools::Declarations::from_catalog(
            maka_tools::ToolCatalog::new(std::iter::empty()).unwrap(),
        );
        let workers = TaskTracker::new();
        let stop = CancellationToken::new();
        let registry = Registry::start_with_timeout(
            services,
            &base_catalog,
            &workers,
            stop.clone(),
            Duration::from_millis(500),
        );

        tokio::time::sleep(Duration::from_millis(200)).await;
        activate_release.notify_one();
        tokio::time::timeout(Duration::from_secs(2), list_entered.notified())
            .await
            .expect("provider must enter listTools before initial deadline");

        tokio::time::timeout(Duration::from_millis(450), registry.wait_initial_ready())
            .await
            .expect("wait_initial_ready must not wait for a second full timeout during listTools");
        assert!(!registry.contains("StalledListTool"));

        list_release.notify_one();
        let hot_load_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while !registry.contains("StalledListTool") {
            assert!(
                tokio::time::Instant::now() < hot_load_deadline,
                "in-flight discovery must still hot-load tool after barrier release"
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        stop.cancel();
        workers.close();
        workers.wait().await;
        application.shutdown().await.unwrap();
        store.drain().await;
    }

    #[test]
    fn timeout_warnings_identify_pending_providers_and_settling_targets() {
        use maka_host_runtime::application::Application;
        use maka_plugin_core::{
            composition::Input,
            contract::{Availability, Cardinality, Export, Import},
            package::{Declaration, EntryDeclaration, Implementation},
        };
        use std::io::Write;
        use tokio::sync::Notify;

        thread_local! {
            static CAPTURED_LOGS: std::cell::RefCell<Option<Arc<std::sync::Mutex<Vec<u8>>>>> =
                const { std::cell::RefCell::new(None) };
        }
        #[derive(Clone)]
        struct ThreadLocalWriter;
        struct ThreadLocalGuard(Option<Arc<std::sync::Mutex<Vec<u8>>>>);
        impl Write for ThreadLocalGuard {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                if let Some(sink) = &self.0 {
                    sink.lock().unwrap().extend_from_slice(buf);
                }
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for ThreadLocalWriter {
            type Writer = ThreadLocalGuard;
            fn make_writer(&'a self) -> Self::Writer {
                ThreadLocalGuard(CAPTURED_LOGS.with(|slot| slot.borrow().clone()))
            }
        }
        struct LogSinkGuard;
        impl Drop for LogSinkGuard {
            fn drop(&mut self) {
                CAPTURED_LOGS.with(|slot| *slot.borrow_mut() = None);
            }
        }

        struct FastHandler;
        impl Handler for FastHandler {
            fn call(
                &self,
                _method: String,
                _input: Value,
                _context: maka_host_runtime::application::Context,
            ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
                Box::pin(async move {
                    Ok(HandlerValue::Json(serde_json::json!({
                        "tools": [{
                            "name": "FastTool",
                            "description": "fast provider tool",
                            "inputSchema": { "type": "object" }
                        }]
                    })))
                })
            }
        }

        struct HungListHandler {
            release: Arc<Notify>,
        }
        impl Handler for HungListHandler {
            fn call(
                &self,
                _method: String,
                _input: Value,
                context: maka_host_runtime::application::Context,
            ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
                let release = self.release.clone();
                Box::pin(async move {
                    tokio::select! {
                        _ = release.notified() => {}
                        _ = context.scope().cancellation.cancelled() => {}
                    }
                    Ok(HandlerValue::Json(serde_json::json!({ "tools": [] })))
                })
            }
        }

        // Install one process-wide subscriber so parallel tests never cache
        // Interest::never() on shared tracing callsites; output routes strictly
        // to this thread's local sink.
        static INIT_TRACING: std::sync::Once = std::sync::Once::new();
        INIT_TRACING.call_once(|| {
            let subscriber = tracing_subscriber::fmt()
                .with_writer(ThreadLocalWriter)
                .with_ansi(false)
                .with_max_level(tracing::Level::WARN)
                .finish();
            let _ = tracing::subscriber::set_global_default(subscriber);
        });

        let log_buf = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        CAPTURED_LOGS.with(|slot| *slot.borrow_mut() = Some(log_buf.clone()));
        let _sink_guard = LogSinkGuard;

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        {
            rt.block_on(async {
                let make_provider_pkg = |id: &str| {
                    make_pkg(
                        id,
                        Declaration {
                            host: Some(EntryDeclaration {
                                implementation: Implementation::Native {
                                    implementation: id.into(),
                                },
                                configuration: serde_json::json!({ "type": "object" }).into(),
                                imports: BTreeMap::new(),
                                exports: BTreeMap::from([(
                                    "tools".into(),
                                    Export {
                                        contract: contract(),
                                        availability: Availability::Required,
                                    },
                                )]),
                            }),
                            hosts: BTreeMap::new(),
                            ui: None,
                            composition: None,
                        },
                    )
                };
                let make_consumer_pkg = |id: &str| {
                    make_pkg(
                        id,
                        Declaration {
                            host: Some(EntryDeclaration {
                                implementation: Implementation::Native {
                                    implementation: id.into(),
                                },
                                configuration: serde_json::json!({ "type": "object" }).into(),
                                imports: BTreeMap::from([(
                                    "toolProviders".into(),
                                    Import {
                                        contract: contract(),
                                        cardinality: Cardinality::Dynamic { max: 8 },
                                    },
                                )]),
                                exports: BTreeMap::new(),
                            }),
                            hosts: BTreeMap::new(),
                            ui: None,
                            composition: None,
                        },
                    )
                };

                let fast_pkg = make_provider_pkg("test.warn.fast");
                let hung_pkg = make_provider_pkg("test.warn.hung");
                let settling_pkg = make_provider_pkg("test.warn.settling");
                let discovery_consumer_pkg = make_consumer_pkg("test.warn.consumer.discovery");
                let settling_consumer_pkg = make_consumer_pkg("test.warn.consumer.settling");

                let hung_release = Arc::new(Notify::new());
                let settling_release = Arc::new(Notify::new());
                let (disc_tx, disc_rx) = tokio::sync::oneshot::channel();
                let disc_tx = Arc::new(std::sync::Mutex::new(Some(disc_tx)));
                let (settle_tx, settle_rx) = tokio::sync::oneshot::channel();
                let settle_tx = Arc::new(std::sync::Mutex::new(Some(settle_tx)));

                let mut native = NativeRegistry::default();
                native
                    .insert(
                        "test.warn.fast".into(),
                        Arc::new(move |_ctx, _cfg| {
                            Box::pin(async move {
                                NativeActivation {
                                    exports: Ok(BTreeMap::from([(
                                        "tools".into(),
                                        maka_plugin_core::runtime::Published {
                                            contract: contract(),
                                            value: Arc::new(FastHandler) as Arc<dyn Handler>,
                                        },
                                    )])),
                                    owner: Arc::new(()),
                                }
                            })
                        }),
                    )
                    .unwrap();
                let hung_release_clone = hung_release.clone();
                native
                    .insert(
                        "test.warn.hung".into(),
                        Arc::new(move |_ctx, _cfg| {
                            let release = hung_release_clone.clone();
                            Box::pin(async move {
                                NativeActivation {
                                    exports: Ok(BTreeMap::from([(
                                        "tools".into(),
                                        maka_plugin_core::runtime::Published {
                                            contract: contract(),
                                            value: Arc::new(HungListHandler { release })
                                                as Arc<dyn Handler>,
                                        },
                                    )])),
                                    owner: Arc::new(()),
                                }
                            })
                        }),
                    )
                    .unwrap();
                let settling_release_clone = settling_release.clone();
                native
                    .insert(
                        "test.warn.settling".into(),
                        Arc::new(move |_ctx, _cfg| {
                            let release = settling_release_clone.clone();
                            Box::pin(async move {
                                release.notified().await;
                                NativeActivation {
                                    exports: Ok(BTreeMap::from([(
                                        "tools".into(),
                                        maka_plugin_core::runtime::Published {
                                            contract: contract(),
                                            value: Arc::new(FastHandler) as Arc<dyn Handler>,
                                        },
                                    )])),
                                    owner: Arc::new(()),
                                }
                            })
                        }),
                    )
                    .unwrap();
                native
                    .insert(
                        "test.warn.consumer.discovery".into(),
                        Arc::new(move |ctx, _cfg| {
                            let tx = disc_tx.clone();
                            Box::pin(async move {
                                if let Some(tx) = tx.lock().unwrap().take() {
                                    let _ = tx.send(ctx.services().clone());
                                }
                                NativeActivation {
                                    exports: Ok(BTreeMap::new()),
                                    owner: Arc::new(()),
                                }
                            })
                        }),
                    )
                    .unwrap();
                native
                    .insert(
                        "test.warn.consumer.settling".into(),
                        Arc::new(move |ctx, _cfg| {
                            let tx = settle_tx.clone();
                            Box::pin(async move {
                                if let Some(tx) = tx.lock().unwrap().take() {
                                    let _ = tx.send(ctx.services().clone());
                                }
                                NativeActivation {
                                    exports: Ok(BTreeMap::new()),
                                    owner: Arc::new(()),
                                }
                            })
                        }),
                    )
                    .unwrap();

                let dir = tempfile::tempdir().unwrap();
                let root = Arc::new(
                    RootOwner::create(
                        &dir.path().join("root"),
                        &RootNamespaces {
                            ownership: dir.path().join("ownership"),
                            control: dir.path().join("control"),
                        },
                    )
                    .unwrap(),
                );
                let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());
                let deployment = Uuid::new_v4();
                let fast_key = Uuid::new_v4();
                let hung_key = Uuid::new_v4();
                let settling_key = Uuid::new_v4();
                let input: Input = serde_json::from_value(serde_json::json!({
                    "instances": {
                        "fast_provider": {
                            "key": fast_key,
                            "package": { "source": "pinned", "package": fast_pkg.application_ref() },
                            "usePackage": "host"
                        },
                        "hung_provider": {
                            "key": hung_key,
                            "package": { "source": "pinned", "package": hung_pkg.application_ref() },
                            "usePackage": "host"
                        },
                        "slow_settler": {
                            "key": settling_key,
                            "package": { "source": "pinned", "package": settling_pkg.application_ref() },
                            "usePackage": "host"
                        },
                        "discovery_consumer": {
                            "key": Uuid::new_v4(),
                            "package": { "source": "pinned", "package": discovery_consumer_pkg.application_ref() },
                            "usePackage": "host",
                            "bindings": {
                                "toolProviders": [
                                    { "kind": "instance", "path": ["fast_provider"], "export": "tools" },
                                    { "kind": "instance", "path": ["hung_provider"], "export": "tools" },
                                    { "kind": "instance", "path": ["slow_settler"], "export": "tools" }
                                ]
                            }
                        },
                        "settling_consumer": {
                            "key": Uuid::new_v4(),
                            "package": { "source": "pinned", "package": settling_consumer_pkg.application_ref() },
                            "usePackage": "host",
                            "bindings": {
                                "toolProviders": [
                                    { "kind": "instance", "path": ["slow_settler"], "export": "tools" }
                                ]
                            }
                        }
                    }
                }))
                .unwrap();
                store
                    .commit_application(
                        deployment,
                        0,
                        input,
                        vec![],
                        vec![
                            fast_pkg,
                            hung_pkg,
                            settling_pkg,
                            discovery_consumer_pkg,
                            settling_consumer_pkg,
                        ],
                    )
                    .await
                    .unwrap();

                let loaded = store.load_application(deployment).await.unwrap().unwrap();
                let policy =
                    Arc::new(maka_host_runtime::application::transport::PeerPolicy::default());
                let application = Application::start_loaded(
                    store.clone(),
                    loaded,
                    native,
                    policy.issuer(),
                    policy,
                    None,
                )
                .unwrap();
                let disc_services = disc_rx.await.unwrap();
                let settle_services = settle_rx.await.unwrap();

                // Wait until both fast_provider and hung_provider bindings are active before starting
                // the discovery timeout check so the timeout deterministically hits phase="discovery".
                let mut watch = disc_services.watch_dynamic_imports();
                tokio::time::timeout(Duration::from_secs(2), async {
                    while watch.borrow().bindings(IMPORT).len() < 2 {
                        watch.changed().await.unwrap();
                    }
                })
                .await
                .expect("fast and hung providers must become active");

                let settling_targets = settle_services
                    .watch_dynamic_imports()
                    .borrow()
                    .settling_targets(IMPORT)
                    .to_vec();
                assert_eq!(settling_targets.len(), 1);
                assert_eq!(settling_targets[0].package_id, "test.warn.settling");
                assert_eq!(settling_targets[0].path, vec!["slow_settler"]);
                assert_eq!(settling_targets[0].export, "tools");

                let base_catalog = crate::tools::Declarations::from_catalog(
                    maka_tools::ToolCatalog::new(std::iter::empty()).unwrap(),
                );
                let workers = TaskTracker::new();
                let stop = CancellationToken::new();

                // 1. Discovery timeout logs pending hung provider (not completed fast provider) and settling target.
                let disc_registry = Registry::start_with_timeout(
                    disc_services,
                    &base_catalog,
                    &workers,
                    stop.clone(),
                    Duration::from_millis(250),
                );
                tokio::time::timeout(Duration::from_secs(2), disc_registry.wait_initial_ready())
                    .await
                    .expect("discovery timeout must release startup barrier");

                let disc_logs = String::from_utf8(log_buf.lock().unwrap().clone()).unwrap();
                let disc_line = disc_logs
                    .lines()
                    .find(|line| line.contains(r#"phase="discovery""#))
                    .unwrap_or_else(|| panic!("missing discovery timeout warn in logs:
{disc_logs}"));
                assert!(
                    disc_line.contains(&hung_key.to_string()),
                    "discovery warn must identify hung provider {hung_key}: {disc_line}"
                );
                assert!(
                    !disc_line.contains(&fast_key.to_string()),
                    "discovery warn must not list already-completed fast provider {fast_key}: {disc_line}"
                );
                assert!(
                    disc_line.contains("test.warn.settling:tools(slow_settler)"),
                    "discovery warn must also report settling target: {disc_line}"
                );

                // 2. Settling-only timeout logs phase="settling" with the exact settling target.
                log_buf.lock().unwrap().clear();
                let settle_registry = Registry::start_with_timeout(
                    settle_services,
                    &base_catalog,
                    &workers,
                    stop.clone(),
                    Duration::from_millis(80),
                );
                tokio::time::timeout(Duration::from_secs(2), settle_registry.wait_initial_ready())
                    .await
                    .expect("settling timeout must release startup barrier");

                let settle_logs = String::from_utf8(log_buf.lock().unwrap().clone()).unwrap();
                let settle_line = settle_logs
                    .lines()
                    .find(|line| line.contains(r#"phase="settling""#))
                    .unwrap_or_else(|| panic!("missing settling timeout warn in logs:
{settle_logs}"));
                assert!(
                    settle_line.contains("test.warn.settling:tools(slow_settler)"),
                    "settling warn must identify stuck settling target: {settle_line}"
                );

                hung_release.notify_waiters();
                settling_release.notify_waiters();
                stop.cancel();
                workers.close();
                workers.wait().await;
                application.shutdown().await.unwrap();
                store.drain().await;
            });
        }
    }
}
