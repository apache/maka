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
use catalog::Catalog;
use maka_agent_api::contract::DataSource;
use maka_agent_api::executor::{
    ExternalConfiguration, ExternalRuntime, NativeCommand, NativeRuntime, NativeRuntimeSwitches,
};
use maka_agent_ports::executor::RootSettlementOwner;
use maka_agent_ports::executor::{Outcome, Request};
use maka_plugin_core::package::PackageRef;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

mod agy;
mod agy_acp;
pub mod agy_front;
mod attachments;
mod candidates;
pub(super) mod catalog;
mod claude;
mod codex;
mod custom_acp;
mod discovery;
mod history;
mod journal;
mod mcp;
mod probe_cache;
mod replay;
mod runtime;
mod steering;
mod tools;
pub(crate) const TURN_ENDED: &str = "Turn ended. No further tools can be called.";
const PRESENTATION_VERSION: u32 = 3;
const AGY_ACP_VERSION: u32 = 5;
const CONTEXT_VERSION: u32 = 6;
const SESSION_TITLE_VERSION: u32 = 7;
const LIVE_TURN_USAGE_VERSION: u32 = 8;
pub(crate) use attachments::{
    MaterializedFile, Materials, append_file_summary, prepare as prepare_attachments,
    remove_materialized_dir,
};
pub(crate) use candidates::{
    AcpProbeOutcome, AcpProbeSlot, AcpProbeWaiter, acp_candidates, mark_configured, start_acp_probe,
};
pub(crate) use custom_acp::test_connection as test_custom_acp_connection;
pub(crate) use history::{ExternalHistoryDelivery, HistoryDelivery, Inputs, PreparedHistory};
pub(crate) use runtime::uses_relative_command_context;
pub(crate) use tools::{
    HostEffects, HostToolReturn, HostTools, RemoteToolProxy, Tools as HostBoundTools,
};

/// Observation addresses from the original runtime acknowledgement. None is a
/// permission to submit another prompt or reconstruct a lost process owner.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "runtime", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum NativeTask {
    Codex {
        thread: String,
        turn: String,
    },
    Claude {
        session: String,
        transcript: PathBuf,
        offset: u64,
        prompt: String,
        images: usize,
    },
    ClaudePty {
        session: String,
    },
    ClaudeStream {
        session: String,
        input: String,
    },
    AntigravityAcp {
        session: String,
        prompt_id: u64,
    },
    CustomAcp {
        agent_id: String,
        session: String,
        protocol_version: u8,
    },
}

impl NativeTask {
    pub(super) fn is_pty(&self) -> bool {
        matches!(self, Self::Claude { .. } | Self::ClaudePty { .. })
    }
}

/// Native's original task owner durably records this before accepting outputs.
/// A failed acknowledgement is not permission to replay native submission.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct NativeBinding {
    /// Version of this adapter-owned descriptor, not a claimed native server version.
    pub adapter_version: u32,
    pub command_basis: String,
    pub resource: maka_process::isolated::Descriptor,
    pub snapshot: Option<maka_process::isolated::SnapshotProof>,
    pub task: NativeTask,
}

impl NativeBinding {
    pub(super) fn supported(&self) -> bool {
        matches!(
            self.adapter_version,
            2 | PRESENTATION_VERSION
                | AGY_ACP_VERSION
                | CONTEXT_VERSION
                | SESSION_TITLE_VERSION
                | LIVE_TURN_USAGE_VERSION
        )
    }
}

pub(crate) trait TaskBinding: Send + Sync {
    fn observation_retired(&self) -> CancellationToken;
    fn owner_stop(&self) -> CancellationToken;
    fn admitted_steering_batches(&self) -> BoxFuture<'_, Result<u64, Error>>;
    fn stop_requested(&self) -> BoxFuture<'_, Result<bool, Error>>;
    fn closed(&self, outcome: Outcome) -> BoxFuture<'_, Result<(), Error>>;
    /// Original Root resources only, not quiescence of every private descendant.
    /// Success means the source owns the proof and any pending SQL ACK, not that the fact is durable.
    fn cleanup(&self, cleanup: OperationCleanup) -> BoxFuture<'_, Result<(), Error>>;
    fn bound(&self, binding: NativeBinding) -> BoxFuture<'_, Result<(), Error>>;
}

#[expect(
    clippy::large_enum_variant,
    reason = "An original task observation transfers its terminal outcome or blocker as one owned value"
)]
pub(crate) enum NativeTaskObservation {
    Known {
        outcome: Outcome,
    },
    Blocked {
        reason: maka_agent_facts::durable::BlockerKind,
        diagnostic: String,
    },
}

fn interrupted() -> Outcome {
    Outcome::Cancelled {
        reason: Some("External agent exited before finishing".into()),
    }
}

async fn await_closed_task(
    resource: &maka_process::isolated::Descriptor,
    cancellation: &CancellationToken,
    retired: &CancellationToken,
) -> Result<maka_process::isolated::ClosedEvidence, Error> {
    use maka_process::isolated::{self, EvidenceInterest, EvidenceWatch};

    let unavailable = |error: isolated::Error| Error::Provider(error.to_string());
    if let Some(evidence) = isolated::closed_evidence(resource)
        .await
        .map_err(unavailable)?
    {
        return Ok(evidence);
    }
    let mut watch = EvidenceWatch::open(resource, EvidenceInterest::Cleanup)
        .await
        .map_err(unavailable)?;
    let observed = tokio::select! {
        biased;
        () = cancellation.cancelled() => Err(Error::ObservationRetired),
        () = retired.cancelled() => Err(Error::ObservationRetired),
        result = watch.wait() => result.map_err(unavailable),
    };
    watch.close().await.map_err(unavailable)?;
    observed?;
    isolated::closed_evidence(resource)
        .await
        .map_err(unavailable)?
        .ok_or(Error::Unknown)
}

#[cfg(test)]
type TestProbe = Arc<
    dyn Fn(String, DiscoverWork, CancellationToken) -> BoxFuture<'static, Result<Value, Error>>
        + Send
        + Sync,
>;

/// Work-host persistent state for external-executor compaction memory refresh flags.
/// Decoupled from local CLI runtime enablement so remote-only external executors work identically.
#[derive(Clone)]
pub(crate) struct ExternalMemoryRefresh {
    sessions: maka_host_runtime::storage::Storage,
}

impl ExternalMemoryRefresh {
    fn memory_refresh_key(conversation_key: &str) -> String {
        format!(
            "memory-refresh/{}",
            hex::encode(Sha256::digest(conversation_key.as_bytes()))
        )
    }

    fn remote_context_usage_key(session_id: &str) -> String {
        format!(
            "remote-context-usage/{}",
            hex::encode(Sha256::digest(session_id.as_bytes()))
        )
    }

    pub(crate) async fn mark_needed(&self, conversation_key: &str) {
        use maka_plugin_core::storage::{Data, Mutation, Store};
        let key = Self::memory_refresh_key(conversation_key);
        let revision = self
            .sessions
            .read(key.clone())
            .await
            .ok()
            .flatten()
            .map(|r| r.revision);
        if let Err(error) = self
            .sessions
            .batch(vec![Mutation {
                key,
                expected_revision: revision,
                data: Data::Present(Value::Bool(true)),
            }])
            .await
        {
            tracing::warn!(%error, "failed to persist external memory refresh marker");
        }
    }

    pub(crate) async fn peek(&self, conversation_key: &str) -> bool {
        use maka_plugin_core::storage::Store;
        let key = Self::memory_refresh_key(conversation_key);
        self.sessions
            .read(key)
            .await
            .ok()
            .flatten()
            .and_then(|record| record.data.value().and_then(Value::as_bool))
            == Some(true)
    }

    pub(crate) async fn take(&self, conversation_key: &str) -> bool {
        use maka_plugin_core::storage::{Data, Mutation, Store};
        let key = Self::memory_refresh_key(conversation_key);
        let Ok(Some(record)) = self.sessions.read(key.clone()).await else {
            return false;
        };
        if record.data.value().and_then(Value::as_bool) != Some(true) {
            return false;
        }
        let _ = self
            .sessions
            .batch(vec![Mutation {
                key,
                expected_revision: Some(record.revision),
                data: Data::Present(Value::Bool(false)),
            }])
            .await;
        true
    }

    /// Tracks context usage emitted by a remote external executor on the work host.
    /// On a cliff drop (< baseline / 2 and drop >= 8,000 tokens), marks the work host's
    /// local refresh flag for `session_id` so the next Run captures a fresh hot-tier snapshot.
    pub(crate) async fn observe_remote_context_usage(
        &self,
        session_id: &str,
        peak_used: u64,
        final_used: u64,
    ) -> bool {
        use maka_plugin_core::storage::{Data, Mutation, Store};
        if final_used == 0 {
            return false;
        }
        let key = Self::remote_context_usage_key(session_id);
        let record = self.sessions.read(key.clone()).await.ok().flatten();
        let revision = record.as_ref().map(|r| r.revision);
        let prev_used = record
            .as_ref()
            .and_then(|r| r.data.value().and_then(Value::as_u64));
        let baseline = prev_used.unwrap_or(0).max(peak_used);
        let cliff_dropped = baseline >= journal::EXTERNAL_COMPACTION_MIN_DROP_TOKENS
            && final_used < baseline / 2
            && baseline.saturating_sub(final_used) >= journal::EXTERNAL_COMPACTION_MIN_DROP_TOKENS;
        if prev_used != Some(final_used) {
            let _ = self
                .sessions
                .batch(vec![Mutation {
                    key,
                    expected_revision: revision,
                    data: Data::Present(Value::from(final_used)),
                }])
                .await;
        }
        if cliff_dropped {
            self.mark_needed(session_id).await;
        }
        cliff_dropped
    }
}

struct ExecutorScope {
    root_id: String,
    source: DataSource,
    package: PackageRef,
}

impl ExecutorScope {
    fn basis(
        &self,
        commands: &BTreeMap<&ExternalRuntime, &NativeCommand>,
    ) -> Result<String, String> {
        let bytes = serde_json::to_vec(&(
            "maka.native-external-basis.v2",
            &self.root_id,
            &self.source.state_domain,
            self.source.deployment,
            &self.source.namespace,
            &self.package,
            commands,
        ))
        .map_err(|error| error.to_string())?;
        Ok(hex::encode(Sha256::digest(bytes)))
    }

    fn matches_catalog_basis(
        &self,
        commands: &BTreeMap<ExternalRuntime, NativeCommand>,
        selected: &ExternalRuntime,
        original: &str,
    ) -> Result<bool, String> {
        // Older v2 descriptors covered the whole catalog. Only the three built-in
        // switches could be added in place, never the selected command or ACP entries.
        let mut catalog = commands.iter().collect::<BTreeMap<_, _>>();
        let optional = commands
            .iter()
            .filter(|(runtime, _)| {
                **runtime != *selected && matches!(runtime, ExternalRuntime::Native(_))
            })
            .collect::<Vec<_>>();
        for omitted in 0..(1 << optional.len()) {
            for (bit, &(runtime, command)) in optional.iter().enumerate() {
                if omitted & (1 << bit) == 0 {
                    catalog.insert(runtime, command);
                } else {
                    catalog.remove(runtime);
                }
            }
            if catalog.len() > 1 && self.basis(&catalog)? == original {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

struct RuntimeInfo {
    name: String,
    basis: String,
}

pub(crate) struct Runtimes {
    pub(crate) configuration: Option<ExternalConfiguration>,
    commands: BTreeMap<ExternalRuntime, NativeCommand>,
    info: BTreeMap<ExternalRuntime, RuntimeInfo>,
}

impl Runtimes {
    fn resolve(
        configuration: Option<ExternalConfiguration>,
        scope: &ExecutorScope,
    ) -> Result<Self, String> {
        let mut commands = BTreeMap::new();
        let mut info = BTreeMap::new();
        let mut add = |runtime: ExternalRuntime, command: NativeCommand, name: String| {
            let basis = scope.basis(&BTreeMap::from([(&runtime, &command)]))?;
            commands.insert(runtime.clone(), command);
            info.insert(runtime, RuntimeInfo { name, basis });
            Ok::<_, String>(())
        };
        if let Some(configuration) = configuration
            .as_ref()
            .filter(|config| config.has_enabled_runtime())
        {
            for runtime in configuration.enabled_runtimes() {
                let command =
                    configuration
                        .command(runtime)
                        .cloned()
                        .unwrap_or_else(|| NativeCommand {
                            executable: runtime.executable().into(),
                            args: Vec::new(),
                            env: BTreeMap::new(),
                        });
                runtime::validate_command(runtime, &command)?;
                add(
                    ExternalRuntime::Native(runtime),
                    command,
                    runtime.name().into(),
                )?;
            }
            for (id, agent) in &configuration.acp_agents {
                agent.validate(id)?;
                if agent.enabled {
                    add(
                        ExternalRuntime::Acp(id.clone()),
                        agent.as_command(),
                        agent.name.clone(),
                    )?;
                }
            }
        }
        Ok(Self {
            configuration,
            commands,
            info,
        })
    }

    pub(super) fn require_runtime(&self, runtime: Option<&str>) -> Result<ExternalRuntime, Error> {
        let runtime =
            ExternalRuntime::parse(runtime.ok_or_else(|| {
                Error::Invalid("External agent requires a runtime selection".into())
            })?)
            .map_err(Error::Invalid)?;
        if !self.commands.contains_key(&runtime) {
            return Err(Error::Invalid(format!(
                "External agent runtime is not enabled: {}",
                runtime.as_str()
            )));
        }
        Ok(runtime)
    }

    pub(crate) fn enabled(&self) -> bool {
        !self.commands.is_empty()
    }

    pub(crate) fn native_switches(&self) -> NativeRuntimeSwitches {
        self.configuration
            .as_ref()
            .map(|configuration| configuration.runtimes.clone())
            .unwrap_or_default()
    }

    fn permits_addition(&self, next: &ExternalConfiguration) -> bool {
        match &self.configuration {
            Some(current) => {
                current.commands == next.commands
                    && current.acp_agents == next.acp_agents
                    && current.runtimes != next.runtimes
                    && current
                        .enabled_runtimes()
                        .all(|runtime| next.runtimes.enabled(runtime))
            }
            None => {
                next.commands == Default::default()
                    && next.acp_agents.is_empty()
                    && next.has_enabled_runtime()
            }
        }
    }

    pub(super) fn basis_for(&self, runtime: &ExternalRuntime) -> &str {
        &self.info[runtime].basis
    }
}

pub(crate) struct CatalogChanges {
    runtimes: tokio::sync::watch::Receiver<Arc<Runtimes>>,
    probes: tokio::sync::watch::Receiver<()>,
}

impl CatalogChanges {
    pub(crate) async fn changed(
        &mut self,
    ) -> Result<CatalogRead, tokio::sync::watch::error::RecvError> {
        tokio::select! {
            biased;
            changed = self.runtimes.changed() => changed.map(|()| CatalogRead::Refresh),
            changed = self.probes.changed() => changed.map(|()| CatalogRead::Snapshot),
        }
    }
}

pub(crate) type AcpProtocolListener = Box<dyn FnOnce(u8) + Send>;

pub(crate) struct External {
    runtimes: tokio::sync::watch::Sender<Arc<Runtimes>>,
    scope: ExecutorScope,
    active_acp_protocols: Arc<std::sync::RwLock<BTreeMap<maka_agent_facts::durable::RunId, u8>>>,
    acp_protocol_listeners:
        std::sync::Mutex<BTreeMap<maka_agent_facts::durable::RunId, AcpProtocolListener>>,
    queries: Arc<maka_plugin_core::work::resources::Resources>,
    catalog: tokio::sync::Mutex<Catalog>,
    catalog_changes: tokio::sync::watch::Sender<()>,
    usage_limits: tokio::sync::Mutex<UsageLimitsCache>,
    probe_cache: Arc<probe_cache::ProbeCache>,
    probe_tasks: tokio_util::task::TaskTracker,
    #[cfg(test)]
    test_probe: Option<TestProbe>,
    agy_update: std::sync::Mutex<agy::UpdateState>,
    stop: CancellationToken,
    endpoints: tokio::sync::Mutex<BTreeMap<(String, ExternalRuntime), Arc<mcp::Endpoint>>>,
    codex_maka_section: Arc<tokio::sync::Mutex<Option<String>>>,
    root: Arc<RootStore>,
    sessions: maka_host_runtime::storage::Storage,
    activation: String,
}
impl External {
    pub(super) fn capture(
        context: &NativeContext,
        root: &maka_event_log::root::RootOwner,
        source: &DataSource,
        configuration: Option<ExternalConfiguration>,
    ) -> Result<Arc<Self>, String> {
        let persistence = context
            .persistence()
            .ok_or("External agents require persistence")?;
        let scope = ExecutorScope {
            root_id: root.root_id().to_owned(),
            source: source.clone(),
            package: context.package().clone(),
        };
        let runtimes = Runtimes::resolve(configuration, &scope)?;
        let prefix = hex::encode(Sha256::digest(
            serde_json::to_vec(&(
                &persistence.source().state_domain,
                persistence.source().deployment,
                context.activation().instance(),
            ))
            .map_err(|error| error.to_string())?,
        ));
        let sessions = maka_host_runtime::storage::Storage::new(
            persistence.store().clone(),
            format!("{prefix}/"),
            maka_plugin_core::storage::Namespace::new(
                "maka.agent.external",
                maka_plugin_core::scope::Scope::Profile,
            )
            .map_err(|error| error.to_string())?,
        );
        Ok(Arc::new(Self {
            scope,
            runtimes: tokio::sync::watch::channel(Arc::new(runtimes)).0,
            active_acp_protocols: Arc::new(std::sync::RwLock::new(BTreeMap::new())),
            acp_protocol_listeners: std::sync::Mutex::new(BTreeMap::new()),
            sessions,
            queries: Arc::default(),
            catalog: tokio::sync::Mutex::new(Catalog::default()),
            catalog_changes: tokio::sync::watch::channel(()).0,
            usage_limits: tokio::sync::Mutex::new(UsageLimitsCache::default()),
            probe_cache: Arc::new(probe_cache::ProbeCache::new(
                root.canonical_path().to_owned(),
                root.root_id().to_owned(),
            )),
            probe_tasks: tokio_util::task::TaskTracker::new(),
            #[cfg(test)]
            test_probe: None,
            agy_update: Default::default(),
            stop: CancellationToken::new(),
            endpoints: tokio::sync::Mutex::new(BTreeMap::new()),
            codex_maka_section: Arc::new(tokio::sync::Mutex::new(None)),
            root: persistence.store().clone(),
            activation: context.activation().epoch().to_string(),
        }))
    }

    pub(super) fn runtimes(&self) -> Arc<Runtimes> {
        self.runtimes.borrow().clone()
    }

    pub(super) fn changes(&self) -> CatalogChanges {
        CatalogChanges {
            runtimes: self.runtimes.subscribe(),
            probes: self.catalog_changes(),
        }
    }

    pub(super) fn enable(&self, next: ExternalConfiguration) -> Result<bool, String> {
        if !self.runtimes().permits_addition(&next) {
            return Ok(false);
        }
        let updated = Runtimes::resolve(Some(next), &self.scope)?;
        self.runtimes.send_replace(Arc::new(updated));
        Ok(true)
    }

    pub(super) fn matches_catalog_basis(&self, accepted: &Accepted) -> Result<bool, String> {
        let runtimes = self.runtimes();
        let selected = runtimes
            .require_runtime(accepted.selection.settings.runtime.as_deref())
            .map_err(|error| error.to_string())?;
        self.scope
            .matches_catalog_basis(&runtimes.commands, &selected, &accepted.basis)
    }

    pub(crate) fn source_identity(&self) -> maka_agent_facts::executor::Binding {
        maka_agent_facts::executor::Binding {
            executor_id: "external"
                .to_owned()
                .try_into()
                .expect("external executor identity"),
            package_id: self.scope.package.id.clone(),
            entry_id: "external".into(),
            activation: self.activation.clone(),
        }
    }
    pub(super) fn memory_refresh(&self) -> ExternalMemoryRefresh {
        ExternalMemoryRefresh {
            sessions: self.sessions.clone(),
        }
    }

    pub(crate) async fn mark_memory_refresh_needed(&self, conversation_key: &str) {
        self.memory_refresh().mark_needed(conversation_key).await;
    }

    pub fn admit(
        self: &Arc<Self>,
        request: Request,
        host_tools: Option<HostTools>,
        binding: Arc<dyn TaskBinding>,
        inputs: Arc<dyn Inputs>,
        isolated: maka_process::isolated::TaskOwner,
    ) -> Result<Admitted, Error> {
        self.require_runtime(request.settings.runtime.as_deref())?;
        Ok(Admitted {
            identity: self.source_identity(),
            execution: Box::new(Call {
                owner: self.clone(),
                request,
                host_tools,
                binding,
                inputs,
                isolated,
            }),
        })
    }
    /// A resource address locates original evidence, not permission to restart
    /// its CLI. OS closure alone cannot establish native business completion.
    #[expect(
        clippy::too_many_arguments,
        reason = "read-only replay verifies the original cursor and Root-owned prefix before publication"
    )]
    pub async fn observe_task(
        &self,
        request: &Request,
        binding: &NativeBinding,
        descriptor: maka_agent_facts::durable::ContentRef,
        after_index: u64,
        expected_prefix: Option<[u8; 32]>,
        output: Arc<dyn OutputSink>,
        lifecycle: Arc<dyn TaskBinding>,
        cancellation: CancellationToken,
    ) -> Result<NativeTaskObservation, Error> {
        if cancellation.is_cancelled() || lifecycle.observation_retired().is_cancelled() {
            return Err(Error::ObservationRetired);
        }
        let blocked = |diagnostic: String| NativeTaskObservation::Blocked {
            reason: maka_agent_facts::durable::BlockerKind::ExternalTaskUnobservable {
                descriptor: descriptor.clone(),
            },
            diagnostic,
        };
        let runtime_matches = match &binding.task {
            NativeTask::Codex { .. } => {
                request.settings.runtime.as_deref() == Some(NativeRuntime::Codex.as_str())
            }
            NativeTask::AntigravityAcp { .. } => {
                request.settings.runtime.as_deref() == Some(NativeRuntime::Antigravity.as_str())
            }
            NativeTask::Claude { .. }
            | NativeTask::ClaudePty { .. }
            | NativeTask::ClaudeStream { .. } => {
                request.settings.runtime.as_deref() == Some(NativeRuntime::Claude.as_str())
            }
            NativeTask::CustomAcp { agent_id, .. } => {
                request.settings.runtime.as_deref() == Some(agent_id.as_str())
            }
        };
        if !binding.supported() || !runtime_matches {
            return Ok(blocked(
                "Original native binding protocol or runtime does not match this task".into(),
            ));
        }
        let retired = lifecycle.observation_retired();
        // The original helper owns these bytes. Recovery does not use the
        // current executable, configuration or credentials to observe them.
        let evidence = match await_closed_task(&binding.resource, &cancellation, &retired).await {
            Ok(evidence) => evidence,
            Err(error @ Error::ObservationRetired) => return Err(error),
            Err(error) => return Ok(blocked(error.to_string())),
        };
        let pipe_receipt = matches!(
            evidence.receipt,
            maka_process::isolated::TaskReceipt::Task {
                terminal_size: None,
                ..
            }
        );
        if evidence.snapshot != binding.snapshot || pipe_receipt != !binding.task.is_pty() {
            return Ok(blocked(
                "Original resource snapshot or transport receipt differs from the recorded binding"
                    .into(),
            ));
        }
        lifecycle.cleanup(OperationCleanup::Confirmed).await?;
        let outcome = if binding.task.is_pty() {
            // The child controls the PTY transcript. Retain only the output already
            // accepted by Maka, and use the owner receipt to end the interrupted run.
            interrupted()
        } else {
            let admitted_steering_batches = lifecycle.admitted_steering_batches().await?;
            let mut input =
                replay::Stream::new(evidence.stdin, cancellation.clone(), retired.clone());
            let mut stream = replay::Stream::new(evidence.stdout, cancellation, retired);
            let count = replay::Count::new(after_index);
            match replay::parse(
                request,
                binding,
                admitted_steering_batches,
                &mut input,
                &mut stream,
                &count,
            )
            .await
            {
                Ok(outcome)
                    if count.total() >= after_index
                        && (expected_prefix == Some(count.prefix())
                            || after_index == 0 && expected_prefix.is_none()) =>
                {
                    input.rewind().await?;
                    stream.rewind().await?;
                    let suffix = replay::Suffix::new(after_index, output.as_ref());
                    let replayed = replay::parse(
                        request,
                        binding,
                        admitted_steering_batches,
                        &mut input,
                        &mut stream,
                        &suffix,
                    )
                    .await?;
                    if !replay::same_outcome(&outcome, &replayed) {
                        return Ok(blocked(
                            "Original protocol changed during read-only replay".into(),
                        ));
                    }
                    outcome
                }
                Err(error @ (Error::Cancelled | Error::ObservationRetired)) => return Err(error),
                Err(error) => {
                    tracing::debug!(%error, "Closed native task has no recoverable completion");
                    interrupted()
                }
                Ok(_) => {
                    tracing::warn!("Closed native task output differs from the accepted history");
                    interrupted()
                }
            }
        };
        lifecycle.closed(outcome.clone()).await?;
        Ok(NativeTaskObservation::Known { outcome })
    }
    pub(super) fn has_runtime(&self, runtime: &ExternalRuntime) -> bool {
        self.runtimes.borrow().commands.contains_key(runtime)
    }
    pub(super) fn display_name(&self, runtime: &ExternalRuntime) -> String {
        self.runtimes
            .borrow()
            .info
            .get(runtime)
            .map(|info| info.name.clone())
            .unwrap_or_else(|| runtime.as_str().to_owned())
    }
    pub(crate) fn active_acp_protocols(
        &self,
    ) -> Arc<std::sync::RwLock<BTreeMap<maka_agent_facts::durable::RunId, u8>>> {
        self.active_acp_protocols.clone()
    }
    pub(crate) fn set_active_acp_protocol(
        &self,
        run_id: maka_agent_facts::durable::RunId,
        version: u8,
    ) {
        self.active_acp_protocols
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(run_id, version);
        let listener = self
            .acp_protocol_listeners
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&run_id);
        if let Some(listener) = listener {
            listener(version);
        }
    }
    pub(crate) fn clear_active_acp_protocol(&self, run_id: maka_agent_facts::durable::RunId) {
        self.active_acp_protocols
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&run_id);
        self.acp_protocol_listeners
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&run_id);
    }
    pub(super) fn has_acp_runtime(&self, id: &str) -> bool {
        self.has_runtime(&ExternalRuntime::Acp(id.to_owned()))
    }
    pub(super) fn active_acp_protocol(
        &self,
        run_id: maka_agent_facts::durable::RunId,
    ) -> Option<u8> {
        self.active_acp_protocols
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&run_id)
            .copied()
    }
    pub(super) fn require_runtime(&self, runtime: Option<&str>) -> Result<ExternalRuntime, Error> {
        self.runtimes.borrow().require_runtime(runtime)
    }
    pub async fn query(
        self: &Arc<Self>,
        cwd: String,
        request: Value,
        cancellation: CancellationToken,
    ) -> Result<Value, Error> {
        if cancellation.is_cancelled() || self.stop.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let kind = request
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Invalid("Missing external query kind".into()))?;
        let selected = request
            .get("runtime")
            .map(|id| self.require_runtime(id.as_str()))
            .transpose()?;
        match kind {
            "status" => {
                let refresh = request
                    .get("refresh")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                self.status(cwd, selected, refresh, cancellation).await
            }
            "usage_limits" => {
                let Some(runtime) = selected.filter(|runtime| match runtime {
                    ExternalRuntime::Native(native) => native.reports_usage_limits(),
                    ExternalRuntime::Acp(_) => true,
                }) else {
                    return Err(Error::Invalid(
                        "Usage limits require a supported runtime".into(),
                    ));
                };
                let refresh = request
                    .get("refresh")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                self.usage_limits(cwd, runtime, refresh, cancellation).await
            }
            _ => Err(Error::Invalid("Unsupported external query kind".into())),
        }
    }
    pub(super) fn catalog_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.catalog_changes.subscribe()
    }

    async fn probe_fingerprint(
        &self,
        runtime: &ExternalRuntime,
        cwd: &str,
    ) -> Option<probe_cache::ProbeFingerprint> {
        let runtimes = self.runtimes();
        let command = runtimes.commands.get(runtime)?;
        let display_name = self.display_name(runtime);
        probe_cache::compute_fingerprint(runtime, &display_name, command, cwd).await
    }

    async fn read_catalog<T>(
        self: &Arc<Self>,
        cwd: String,
        selected: Option<ExternalRuntime>,
        read: catalog::Read,
        force_refresh: bool,
        cancellation: CancellationToken,
        extract: impl Fn(&Catalog) -> (T, bool),
    ) -> Result<T, Error> {
        if cancellation.is_cancelled() || self.stop.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let runtimes: Vec<ExternalRuntime> = self
            .runtimes()
            .commands
            .keys()
            .filter(|runtime| {
                selected
                    .as_ref()
                    .is_none_or(|selected| selected == *runtime)
            })
            .cloned()
            .collect();
        let mut changes = self.catalog_changes();
        let mut cache = self.catalog.lock().await;
        cache.failure()?;
        if cancellation.is_cancelled() || self.stop.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let mut fingerprints: BTreeMap<ExternalRuntime, Option<probe_cache::ProbeFingerprint>> =
            BTreeMap::new();
        let mut persisted_stale: BTreeMap<ExternalRuntime, Value> = BTreeMap::new();
        let mode = if read == catalog::Read::Snapshot {
            catalog::PrepareMode::ReadOnly
        } else if force_refresh {
            catalog::PrepareMode::ForceRefresh
        } else if !cache.is_hot(&cwd, &runtimes, Instant::now()) {
            catalog::PrepareMode::Passive
        } else {
            catalog::PrepareMode::ReadOnly
        };
        if mode != catalog::PrepareMode::ReadOnly {
            drop(cache);
            for runtime in &runtimes {
                if cancellation.is_cancelled() || self.stop.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                let fp = self.probe_fingerprint(runtime, &cwd).await;
                fingerprints.insert(runtime.clone(), fp);
            }
            if mode == catalog::PrepareMode::Passive {
                let to_hydrate: Vec<(ExternalRuntime, probe_cache::ProbeFingerprint)> = {
                    let cache = self.catalog.lock().await;
                    runtimes
                        .iter()
                        .filter_map(|runtime| {
                            let fp = fingerprints.get(runtime).and_then(Option::as_ref)?;
                            cache
                                .needs_hydration(&cwd, runtime, Some(fp))
                                .then(|| (runtime.clone(), fp.clone()))
                        })
                        .collect()
                };
                for (runtime, fp) in to_hydrate {
                    if cancellation.is_cancelled() || self.stop.is_cancelled() {
                        return Err(Error::Cancelled);
                    }
                    if let Some(snapshot) = self.probe_cache.get_catalog(&fp).await {
                        persisted_stale.insert(runtime, snapshot);
                    }
                }
            }
            cache = self.catalog.lock().await;
            cache.failure()?;
            if cancellation.is_cancelled() || self.stop.is_cancelled() {
                return Err(Error::Cancelled);
            }
            cache.prepare_cwd(&cwd);
            for runtime in &runtimes {
                let fp = fingerprints.get(runtime).cloned().flatten();
                cache.reconcile_fingerprint(runtime, fp.as_ref());
                if let Some(snapshot) = persisted_stale.remove(runtime) {
                    cache.seed_stale(runtime.clone(), fp, snapshot);
                }
            }
        }
        let (generation, work) = cache.prepare(
            &cwd,
            runtimes.into_iter().map(|runtime| {
                let fp = fingerprints.get(&runtime).cloned().flatten();
                (runtime, fp)
            }),
            mode,
            Instant::now(),
        );
        for (runtime, probe_epoch) in work {
            let owner = self.clone();
            let cwd = cwd.clone();
            let fingerprint = fingerprints.get(&runtime).cloned().flatten();
            self.probe_tasks.spawn(async move {
                let result = if owner.stop.is_cancelled() {
                    Err(Error::Cancelled)
                } else {
                    owner
                        .discover(
                            cwd,
                            DiscoverWork::Runtime(runtime.clone()),
                            owner.stop.child_token(),
                        )
                        .await
                };
                let still_current =
                    owner
                        .catalog
                        .lock()
                        .await
                        .is_current_probe(generation, &runtime, probe_epoch);
                if still_current
                    && !owner.stop.is_cancelled()
                    && let Ok(ref value) = result
                    && let Some(ref fp) = fingerprint
                {
                    owner
                        .probe_cache
                        .store_catalog(fp.clone(), value, &owner.stop)
                        .await;
                }
                if owner.catalog.lock().await.publish(
                    generation,
                    runtime,
                    probe_epoch,
                    fingerprint,
                    result,
                    Instant::now(),
                ) {
                    owner.catalog_changes.send_modify(|_| {});
                }
            });
        }
        loop {
            changes.borrow_and_update();
            cache.failure()?;
            if !cache.is_current(generation) {
                return Err(Error::Invalid(
                    "Native catalog workspace changed; retry the read".into(),
                ));
            }
            let (output, refreshing) = extract(&cache);
            if read != catalog::Read::Resolve || !refreshing {
                return Ok(output);
            }
            drop(cache);
            tokio::select! { biased;
                () = cancellation.cancelled() => return Err(Error::Cancelled),
                () = self.stop.cancelled() => return Err(Error::Retired),
                result = changes.changed() => result.map_err(|_| Error::Retired)?,
            }
            cache = self.catalog.lock().await;
        }
    }

    pub(super) async fn catalog(
        self: &Arc<Self>,
        cwd: String,
        selected: Option<ExternalRuntime>,
        read: catalog::Read,
        cancellation: CancellationToken,
    ) -> Result<(Vec<Value>, bool, bool), Error> {
        let selected_for_extract = selected.clone();
        self.read_catalog(cwd, selected, read, false, cancellation, |cache| {
            let snapshot = cache.snapshot(selected_for_extract.as_ref());
            let refreshing = snapshot.1;
            (snapshot, refreshing)
        })
        .await
    }

    async fn status(
        self: &Arc<Self>,
        cwd: String,
        selected: Option<ExternalRuntime>,
        refresh: bool,
        cancellation: CancellationToken,
    ) -> Result<Value, Error> {
        let selected_for_extract = selected.clone();
        let records = self
            .read_catalog(
                cwd,
                selected,
                catalog::Read::Resolve,
                refresh,
                cancellation,
                |cache| {
                    let (_, refreshing, _) = cache.snapshot(selected_for_extract.as_ref());
                    let records = if refreshing {
                        Vec::new()
                    } else {
                        cache.status_records(
                            self.runtimes()
                                .commands
                                .keys()
                                .filter(|runtime| {
                                    selected_for_extract
                                        .as_ref()
                                        .is_none_or(|selected| selected == *runtime)
                                })
                                .map(|runtime| (runtime.clone(), self.display_name(runtime))),
                        )
                    };
                    (records, refreshing)
                },
            )
            .await?;
        Ok(Value::Array(records))
    }

    fn spawn_usage_limits_probe(
        self: &Arc<Self>,
        cwd: String,
        runtime: ExternalRuntime,
        fingerprint: Option<probe_cache::ProbeFingerprint>,
        tx: tokio::sync::watch::Sender<UsageOutcome>,
    ) {
        if self.stop.is_cancelled() {
            let _ = tx.send(Some(Err(Error::Cancelled)));
            return;
        }
        let owner = self.clone();
        self.probe_tasks.spawn(async move {
            let result = if owner.stop.is_cancelled() {
                Err(Error::Cancelled)
            } else {
                owner
                    .discover(
                        cwd.clone(),
                        DiscoverWork::UsageLimits(runtime.clone()),
                        owner.stop.child_token(),
                    )
                    .await
            };
            let still_current = owner
                .usage_limits
                .lock()
                .await
                .is_current_probe(&cwd, &runtime, &tx);
            if still_current
                && !owner.stop.is_cancelled()
                && let Ok(ref value) = result
                && let Some(ref fp) = fingerprint
            {
                owner
                    .probe_cache
                    .store_usage_limits(fp.clone(), value, &owner.stop)
                    .await;
            }
            owner.usage_limits.lock().await.complete(
                &cwd,
                runtime,
                fingerprint,
                tx,
                result,
                Instant::now(),
            );
        });
    }

    async fn usage_limits(
        self: &Arc<Self>,
        cwd: String,
        runtime: ExternalRuntime,
        force_refresh: bool,
        cancellation: CancellationToken,
    ) -> Result<Value, Error> {
        self.catalog.lock().await.failure()?;
        if cancellation.is_cancelled() || self.stop.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let mut completion = if !force_refresh {
            match self
                .usage_limits
                .lock()
                .await
                .fast_path(&cwd, &runtime, Instant::now())
            {
                Some(UsageFastPath::Immediate(value)) => return Ok(value),
                Some(UsageFastPath::Wait(rx)) => Some(rx),
                None => None,
            }
        } else {
            None
        };
        if completion.is_none() {
            let fingerprint = self.probe_fingerprint(&runtime, &cwd).await;
            if cancellation.is_cancelled() || self.stop.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let persisted_stale = if !force_refresh
                && let Some(ref fp) = fingerprint
                && self
                    .usage_limits
                    .lock()
                    .await
                    .needs_hydration(&cwd, &runtime, Some(fp))
            {
                self.probe_cache.get_usage_limits(fp).await
            } else {
                None
            };
            let mut cache = self.usage_limits.lock().await;
            if cancellation.is_cancelled() || self.stop.is_cancelled() {
                return Err(Error::Cancelled);
            }
            match cache.prepare(
                &cwd,
                runtime.clone(),
                fingerprint.clone(),
                persisted_stale,
                force_refresh,
                Instant::now(),
            ) {
                UsagePlan::Immediate(value) => return Ok(value),
                UsagePlan::StaleAndRefresh { mut value, tx } => {
                    self.spawn_usage_limits_probe(cwd.clone(), runtime, fingerprint, tx);
                    if let Some(obj) = value.as_object_mut() {
                        obj.insert("refreshing".into(), Value::Bool(true));
                    }
                    return Ok(value);
                }
                UsagePlan::Wait(rx) => completion = Some(rx),
                UsagePlan::FetchAndWait { tx, rx } => {
                    self.spawn_usage_limits_probe(cwd.clone(), runtime, fingerprint, tx);
                    completion = Some(rx);
                }
            }
        }
        let mut completion = completion.expect("usage limits completion receiver");
        loop {
            if let Some(result) = completion.borrow_and_update().clone() {
                return result;
            }
            tokio::select! { biased;
                () = cancellation.cancelled() => return Err(Error::Cancelled),
                () = self.stop.cancelled() => return Err(Error::Retired),
                changed = completion.changed() => {
                    if changed.is_err() {
                        return Err(Error::Retired);
                    }
                }
            }
        }
    }

    async fn discover(
        self: &Arc<Self>,
        cwd: String,
        work_kind: DiscoverWork,
        cancellation: CancellationToken,
    ) -> Result<Value, Error> {
        let mut ticket = self.catalog.lock().await.admit(&self.queries)?;
        let owner = self.clone();
        let (send, receive) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            ticket.start();
            let cancel = cancellation.child_token();
            let work = async {
                #[cfg(test)]
                if let Some(hook) = owner.test_probe.clone() {
                    return hook(cwd, work_kind, cancel.clone()).await;
                }
                let runtimes = owner.runtimes();
                match work_kind {
                    DiscoverWork::Runtime(runtime) => {
                        let name = owner.display_name(&runtime);
                        discovery::discover_runtime(
                            &runtimes.commands,
                            &name,
                            &cwd,
                            runtime,
                            cancel.clone(),
                        )
                        .await
                    }
                    DiscoverWork::UsageLimits(runtime) => {
                        discovery::usage_limits(&runtimes.commands, &cwd, runtime, cancel.clone())
                            .await
                    }
                }
            };
            tokio::pin!(work);
            let result = tokio::select! {
                result = &mut work => result,
                () = owner.stop.cancelled() => { cancel.cancel(); work.await },
            };
            owner.catalog.lock().await.observe(&result);
            ticket.complete(if matches!(result, Err(Error::CleanupUnconfirmed)) {
                Err("Native discovery cleanup is unconfirmed".into())
            } else {
                Ok(())
            });
            let _ = send.send(result);
        });
        match receive.await {
            Ok(result) => result,
            Err(_) => {
                let result = Err(Error::CleanupUnconfirmed);
                self.catalog.lock().await.observe(&result);
                result
            }
        }
    }
    async fn ensure_endpoint(
        &self,
        conversation: &str,
        session: &str,
        runtime: ExternalRuntime,
    ) -> Result<Arc<mcp::Endpoint>, Error> {
        let mut endpoints = self.endpoints.lock().await;
        if self.stop.is_cancelled() {
            return Err(Error::Retired);
        }
        let key = (conversation.to_owned(), runtime);
        if !endpoints.contains_key(&key) {
            let endpoint = mcp::Endpoint::open(session.to_owned()).await?;
            endpoints.insert(key.clone(), endpoint);
        }
        let endpoint = endpoints[&key].clone();
        if endpoint.session_id != session || self.stop.is_cancelled() {
            return Err(Error::Retired);
        }
        endpoint.local_addr().await?;
        Ok(endpoint)
    }
    async fn bridge(
        &self,
        request: &Request,
        tools: tools::Tools,
        directory: PathBuf,
        history_delivery: history::HistoryDelivery,
    ) -> Result<Arc<mcp::Bridge>, Error> {
        let runtime = self.require_runtime(request.settings.runtime.as_deref())?;
        let endpoint = self
            .ensure_endpoint(
                &request.conversation_key,
                &request.execution.session_id,
                runtime,
            )
            .await?;
        tokio::fs::create_dir_all(&directory)
            .await
            .map_err(|e| Error::Provider(e.to_string()))?;
        endpoint.bind(tools, directory, history_delivery)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "remote turn binds scratch cwd, remote MCP proxy, output sink, steering queue, and isolated TaskOwner"
    )]
    pub(crate) async fn execute_remote(
        self: &Arc<Self>,
        source_root: &str,
        session_id: &str,
        runtime_name: &str,
        model: Option<String>,
        effort: Option<String>,
        launch_cwd: &str,
        message: String,
        instructions: Option<String>,
        images: Vec<Value>,
        files: Vec<Value>,
        proxy: tools::RemoteToolProxy,
        history_delivery: history::HistoryDelivery,
        output: Arc<dyn OutputSink>,
        steering_notify: Arc<tokio::sync::Notify>,
        steering_queue: Arc<std::sync::Mutex<std::collections::VecDeque<Value>>>,
        on_acp_protocol: Option<AcpProtocolListener>,
        isolated: maka_process::isolated::TaskOwner,
        cancellation: CancellationToken,
    ) -> Result<Outcome, Error> {
        let runtime = self.require_runtime(Some(runtime_name))?;
        let runtimes = self.runtimes();
        let config = &runtimes.commands[&runtime];
        let conversation_key = format!("remote:{source_root}:{session_id}");
        let endpoint = mcp::Endpoint::open(conversation_key.clone()).await?;
        endpoint.local_addr().await?;
        let mcp_dir = isolated.inputs().join("mcp");
        tokio::fs::create_dir_all(&mcp_dir)
            .await
            .map_err(|e| Error::Provider(e.to_string()))?;
        let bridge = endpoint.bind_remote(proxy, mcp_dir, history_delivery)?;
        let command_basis = runtime::command_basis(config, launch_cwd)?;
        let synthetic_request = Request {
            task_id: maka_agent_facts::durable::ExternalTaskId::new(),
            language: maka_agent_facts::language::Language::default(),
            execution: maka_agent_facts::durable::ExecutionIdentity {
                session_id: conversation_key.clone(),
                run_id: maka_agent_facts::durable::RunId::new(),
                turn_id: Uuid::new_v4().to_string(),
            },
            conversation_key: conversation_key.clone(),
            content: maka_agent_facts::input::MessageInput {
                preparation: Vec::new(),
                text: message.clone(),
                display_text: None,
                attachments: None,
                quotes: None,
                directory_references: None,
                inline_references: None,
                stage_context: None,
                turn_recommendations: None,
            },
            cwd: launch_cwd.to_owned(),
            instructions: instructions.clone(),
            settings: maka_agent_facts::executor::Settings {
                model: model.clone(),
                thinking_level: effort
                    .as_deref()
                    .and_then(|e| maka_agent_facts::executor::Effort::try_from(e.to_owned()).ok()),
                runtime: Some(runtime_name.to_owned()),
            },
        };
        struct EphemeralBinding(CancellationToken);
        impl TaskBinding for EphemeralBinding {
            fn observation_retired(&self) -> CancellationToken {
                self.0.clone()
            }
            fn owner_stop(&self) -> CancellationToken {
                self.0.clone()
            }
            fn admitted_steering_batches(&self) -> BoxFuture<'_, Result<u64, Error>> {
                Box::pin(async { Ok(0) })
            }
            fn stop_requested(&self) -> BoxFuture<'_, Result<bool, Error>> {
                let cancelled = self.0.is_cancelled();
                Box::pin(async move { Ok(cancelled) })
            }
            fn closed(&self, _outcome: Outcome) -> BoxFuture<'_, Result<(), Error>> {
                Box::pin(async { Ok(()) })
            }
            fn cleanup(&self, _cleanup: OperationCleanup) -> BoxFuture<'_, Result<(), Error>> {
                Box::pin(async { Ok(()) })
            }
            fn bound(&self, _binding: NativeBinding) -> BoxFuture<'_, Result<(), Error>> {
                Box::pin(async { Ok(()) })
            }
        }
        let binding: Arc<dyn TaskBinding> = Arc::new(EphemeralBinding(cancellation.clone()));
        let mut journal = journal::ProtocolSession::load(
            self.sessions.clone(),
            &synthetic_request,
            binding,
            command_basis,
            &isolated,
            cancellation.clone(),
        )
        .await?;
        let mut steering =
            steering::Steering::remote(cancellation.clone(), steering_notify, steering_queue);
        let mut native_request = serde_json::json!({
            "kind": "execute",
            "runtime": runtime_name,
            "cwd": launch_cwd,
            "remote": true,
            "message": message,
            "images": images,
            "files": files,
            "tools": bridge.definitions(),
        })
        .as_object()
        .expect("remote worker request")
        .clone();
        if let Some(model) = model.as_deref() {
            native_request.insert("model".into(), model.into());
        }
        if let Some(effort) = effort.as_deref() {
            native_request.insert("effort".into(), effort.into());
        }
        if let Some(instructions) = instructions.as_deref() {
            native_request.insert("instructions".into(), instructions.into());
        }
        if let Some(resume) = journal.native_session() {
            native_request.insert("resume".into(), resume.into());
        }
        struct AcpProtocolListenerGuard<'a> {
            external: &'a External,
            run_id: maka_agent_facts::durable::RunId,
        }
        impl Drop for AcpProtocolListenerGuard<'_> {
            fn drop(&mut self) {
                self.external
                    .acp_protocol_listeners
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&self.run_id);
            }
        }
        let _acp_listener_guard = on_acp_protocol.map(|listener| {
            let run_id = synthetic_request.execution.run_id;
            self.acp_protocol_listeners
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(run_id, listener);
            AcpProtocolListenerGuard {
                external: self,
                run_id,
            }
        });
        let tracker = Arc::new(ContextUsageTracker::new(output));
        let result = runtime::execute(
            runtime,
            self,
            launch_cwd,
            native_request.into(),
            &mut journal,
            tracker.clone(),
            bridge.clone(),
            &mut steering,
            None,
            isolated,
        )
        .await;
        let (peak_used, final_used) = tracker.snapshot();
        if final_used > 0
            && let Err(error) = journal.observe_context_usage(peak_used, final_used).await
        {
            tracing::warn!(%error, "failed to persist remote external executor context usage checkpoint");
        }
        let _ = bridge.close().await;
        let _ = endpoint.finish().await;
        result
    }
    pub async fn remove_sessions(&self, sessions: &[String]) -> Result<(), String> {
        let selected = self
            .endpoints
            .lock()
            .await
            .iter()
            .filter(|(_, endpoint)| sessions.contains(&endpoint.session_id))
            .map(|(key, endpoint)| (key.clone(), endpoint.clone()))
            .collect::<Vec<_>>();
        self.finish_endpoints(selected).await
    }
    async fn finish_endpoints(
        &self,
        selected: Vec<((String, ExternalRuntime), Arc<mcp::Endpoint>)>,
    ) -> Result<(), String> {
        let mut failure = None;
        for (key, endpoint) in selected {
            match endpoint.finish().await {
                Ok(()) => {
                    let mut endpoints = self.endpoints.lock().await;
                    if endpoints
                        .get(&key)
                        .is_some_and(|current| Arc::ptr_eq(current, &endpoint))
                    {
                        endpoints.remove(&key);
                    }
                }
                Err(error) => failure = Some(error.to_string()),
            }
        }
        failure.map_or(Ok(()), Err)
    }
    fn maybe_update_antigravity(self: &Arc<Self>, cwd: &str) {
        if self.stop.is_cancelled() {
            return;
        }
        let runtimes = self.runtimes();
        let Some(config) = runtimes
            .commands
            .get(&ExternalRuntime::Native(NativeRuntime::Antigravity))
        else {
            return;
        };
        if agy::auto_update_disabled(config) {
            return;
        }
        let Ok(mut ticket) = self.queries.reserve() else {
            return;
        };
        if !self
            .agy_update
            .lock()
            .expect("agy update lock poisoned")
            .try_start(Instant::now())
        {
            return;
        }
        let config = config.clone();
        let owner = self.clone();
        let cwd = cwd.to_owned();
        tokio::spawn(async move {
            ticket.start();
            struct ClearInFlight<'a>(&'a External);
            impl Drop for ClearInFlight<'_> {
                fn drop(&mut self) {
                    self.0
                        .agy_update
                        .lock()
                        .expect("agy update lock poisoned")
                        .finish(Instant::now());
                }
            }
            let _clear = ClearInFlight(&owner);
            let result = agy::background_update(&config, &cwd, owner.stop.child_token()).await;
            ticket.complete(if matches!(result, Err(Error::CleanupUnconfirmed)) {
                Err("agy background update cleanup is unconfirmed".into())
            } else {
                Ok(())
            });
        });
    }
    pub async fn finish(&self) -> Result<(), String> {
        self.stop.cancel();
        // Fence late catalog and usage_limits spawns before closing probe_tasks so every
        // spawned refresh is included in the bounded shutdown wait.
        drop(self.catalog.lock().await);
        drop(self.usage_limits.lock().await);
        self.probe_tasks.close();
        let selected = self
            .endpoints
            .lock()
            .await
            .iter()
            .map(|(key, endpoint)| (key.clone(), endpoint.clone()))
            .collect();
        let endpoints = self.finish_endpoints(selected).await;
        // Share the 5s resource shutdown budget with probe_tasks so a wedged probe
        // cannot hang Owner::close() indefinitely.
        let (queries, probe_tasks) = tokio::join!(
            self.queries.finish(),
            tokio::time::timeout(PROBE_FINISH_TIMEOUT, self.probe_tasks.wait()),
        );
        let queries = queries.map_err(|e| e.to_string());
        let probe_tasks = probe_tasks.map_err(|_| "External probe tasks did not settle".to_owned());
        let sessions = self.sessions.finish().await;
        queries?;
        probe_tasks?;
        endpoints?;
        sessions
    }
}
struct Call {
    owner: Arc<External>,
    request: Request,
    host_tools: Option<HostTools>,
    binding: Arc<dyn TaskBinding>,
    inputs: Arc<dyn Inputs>,
    isolated: maka_process::isolated::TaskOwner,
}
#[derive(Default)]
pub(super) struct CallResources {
    pipes: std::sync::OnceLock<Arc<maka_plugin_core::work::resources::Resources>>,
    bridge: std::sync::OnceLock<Arc<mcp::Bridge>>,
    prelaunch_seal: std::sync::Mutex<Option<Arc<PrelaunchSeal>>>,
    materialized_dirs: std::sync::Mutex<Vec<PathBuf>>,
}
impl CallResources {
    pub(super) fn record_materialized_dir(&self, dir: PathBuf) {
        self.materialized_dirs
            .lock()
            .expect("materialized dir custody")
            .push(dir);
    }
    async fn cleanup_materialized_dirs(&self) -> Result<(), String> {
        let dirs = std::mem::take(
            &mut *self
                .materialized_dirs
                .lock()
                .expect("materialized dir custody"),
        );
        if dirs.is_empty() {
            return Ok(());
        }
        let failures = tokio::task::spawn_blocking(move || {
            let mut failures = Vec::new();
            for dir in dirs {
                if let Err(error) = attachments::remove_materialized_dir(&dir) {
                    failures.push((dir, error));
                }
            }
            failures
        })
        .await
        .map_err(|error| format!("External attachment cleanup worker failed: {error}"))?;
        if failures.is_empty() {
            return Ok(());
        }
        let details: Vec<String> = failures
            .into_iter()
            .map(|(dir, error)| format!("{}: {error}", dir.display()))
            .collect();
        let diagnostic = format!("External attachment cleanup failed: {}", details.join("; "));
        tracing::warn!(%diagnostic, "Failed to remove materialized external attachment copies");
        Err(diagnostic)
    }
}
struct PrelaunchSeal {
    seal: maka_process::isolated::NoLaunchSeal,
    binding: Arc<dyn TaskBinding>,
    recording: tokio::sync::Mutex<()>,
}
impl PrelaunchSeal {
    async fn settle_cleanup(&self) -> Result<(), Error> {
        let _recording = self.recording.lock().await;
        self.seal
            .record()
            .await
            .map_err(|error| Error::Persistence(error.to_string()))?;
        self.binding.cleanup(OperationCleanup::Confirmed).await?;
        Ok(())
    }
}
async fn seal_prelaunch(
    isolated: maka_process::isolated::TaskOwner,
    binding: Arc<dyn TaskBinding>,
    root_resources: &Arc<CallResources>,
) -> Result<(), Error> {
    let original = Arc::new(PrelaunchSeal {
        seal: isolated.into_no_launch_seal(),
        binding,
        recording: tokio::sync::Mutex::new(()),
    });
    *root_resources
        .prelaunch_seal
        .lock()
        .expect("original prelaunch custody") = Some(original.clone());
    let result = original.settle_cleanup().await;
    if result.is_ok() {
        root_resources
            .prelaunch_seal
            .lock()
            .expect("original prelaunch custody")
            .take();
    }
    result
}
async fn reject_prelaunch(
    isolated: maka_process::isolated::TaskOwner,
    binding: Arc<dyn TaskBinding>,
    root_resources: &Arc<CallResources>,
    code: &'static str,
    message: String,
) -> Result<Outcome, Error> {
    seal_prelaunch(isolated, binding.clone(), root_resources).await?;
    let outcome = Outcome::Failed {
        message,
        code: Some(code.into()),
        recoverable: false,
    };
    binding.closed(outcome.clone()).await?;
    Ok(outcome)
}
impl maka_agent_ports::executor::RootSettlementOwner for CallResources {
    fn original_root_cleanup(&self) -> OperationCleanup {
        if self.pipes.get().is_none_or(|resources| resources.is_idle())
            && self.bridge.get().is_none_or(|bridge| bridge.drained())
            && self
                .prelaunch_seal
                .lock()
                .expect("original prelaunch custody")
                .is_none()
        {
            OperationCleanup::Confirmed
        } else {
            OperationCleanup::Unconfirmed
        }
    }
    fn original_root_cleanup_signal(self: Arc<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let prelaunch_seal = self
                .prelaunch_seal
                .lock()
                .expect("original prelaunch custody")
                .clone();
            let seal = async {
                if let Some(prelaunch_seal) = prelaunch_seal {
                    match prelaunch_seal.settle_cleanup().await {
                        Ok(()) => {
                            self.prelaunch_seal
                                .lock()
                                .expect("original prelaunch custody")
                                .take();
                        }
                        Err(error) => {
                            tracing::error!(%error, "Original no-launch seal remains unsettled");
                            std::future::pending::<()>().await;
                        }
                    }
                }
            };
            let pipes = async {
                if let Some(resources) = self.pipes.get()
                    && let Err(error) = resources.settle().await
                {
                    tracing::error!(%error, "Original pipe resource settlement remains unconfirmed");
                    std::future::pending::<()>().await;
                }
            };
            let bridge = async {
                if let Some(bridge) = self.bridge.get() {
                    let _business = bridge.close().await;
                    bridge.clone().original_root_cleanup_signal().await;
                }
            };
            tokio::join!(seal, pipes, bridge);
            // Best-effort reclamation of per-turn temp copies after physical settlement;
            // a temp-file removal error must not pin Root lease release forever.
            let _ = self.cleanup_materialized_dirs().await;
        })
    }
}
impl executor::Execution for Call {
    fn execute(
        self: Box<Self>,
        execution: Arc<dyn maka_plugin_core::work::WorkCustody>,
        output: Arc<dyn OutputSink>,
        cancellation: CancellationToken,
    ) -> BoxFuture<'static, Settlement> {
        Box::pin(async move {
            let resources = Arc::new(CallResources::default());
            let mut bridge = None;
            let result = self
                .run(execution, output, cancellation, &mut bridge, &resources)
                .await;
            if let Some(bridge) = bridge {
                let _ = resources.bridge.set(bridge.clone());
                let pending = resources
                    .pipes
                    .get()
                    .is_some_and(|pipes| pipes.has_pending());
                if !pending {
                    let _business = bridge.close().await;
                }
            }
            let cleanup = resources.original_root_cleanup();
            if matches!(cleanup, OperationCleanup::Confirmed) {
                let _ = resources.cleanup_materialized_dirs().await;
            }
            Settlement::new(result, cleanup, resources)
        })
    }
}
impl Call {
    async fn run(
        self: Box<Self>,
        execution: Arc<dyn maka_plugin_core::work::WorkCustody>,
        output: Arc<dyn OutputSink>,
        cancellation: CancellationToken,
        root_bridge: &mut Option<Arc<mcp::Bridge>>,
        root_resources: &Arc<CallResources>,
    ) -> Result<Outcome, Error> {
        let Self {
            owner,
            request,
            host_tools,
            binding,
            inputs,
            isolated,
        } = *self;
        if cancellation.is_cancelled() || binding.observation_retired().is_cancelled() {
            seal_prelaunch(isolated, binding, root_resources).await?;
            return Err(Error::ObservationRetired);
        }
        let cwd = request.cwd.as_str();
        let material_root = isolated.inputs();
        enum PrelaunchError {
            Rejected { code: &'static str, message: String },
            Other(Error),
        }
        impl From<Error> for PrelaunchError {
            fn from(error: Error) -> Self {
                match error {
                    Error::Invalid(_) | Error::Provider(_) => Self::Rejected {
                        code: "native_preparation_failed",
                        message: error.to_string(),
                    },
                    other => Self::Other(other),
                }
            }
        }
        let prepared = async {
            owner
                .root
                .session_for_work(execution.as_ref(), &request.execution.session_id)
                .map_err(|e| Error::Persistence(e.to_string()))?;
            let runtime = owner.require_runtime(request.settings.runtime.as_deref())?;
            let runtimes = owner.runtimes();
            let config = &runtimes.commands[&runtime];
            let host_tools = tools::Tools::bind(
                host_tools.clone(),
                &request,
                execution.clone(),
                &owner,
                cancellation.clone(),
            )
            .await?;
            let (artifacts, scope) = inputs.artifacts();
            if scope.session != request.execution.session_id {
                return Err(Error::Invalid(
                    "External artifact scope belongs to another session".into(),
                )
                .into());
            }
            let mut materials = attachments::prepare(
                &artifacts,
                &scope,
                &request.content,
                request.language,
                &cancellation,
                &material_root,
            )
            .await?;
            let command_basis = runtime::command_basis(config, cwd)?;
            let mut journal = journal::ProtocolSession::load(
                owner.sessions.clone(),
                &request,
                binding.clone(),
                command_basis,
                &isolated,
                cancellation.clone(),
            )
            .await?;
            let _ = root_resources
                .pipes
                .set(journal.observation().resources.clone());
            let history_delivery = if matches!(
                &runtime,
                ExternalRuntime::Native(NativeRuntime::Antigravity)
            ) {
                history::HistoryDelivery::for_antigravity(&host_tools)
            } else {
                history::HistoryDelivery::for_tools(&host_tools)
            };
            let deferred_history = if matches!(runtime, ExternalRuntime::Acp(_)) {
                Some(runtime::DeferredHistory {
                    delivery: history_delivery,
                    inputs: inputs.clone(),
                    task_id: request.task_id,
                    material_root: material_root.clone(),
                })
            } else {
                if let history::HistoryApplyOutcome::DeferredResource(delivery) = history_delivery
                    .apply(
                        inputs.as_ref(),
                        request.task_id,
                        journal.last_delivered_run(),
                        &material_root,
                        &mut materials.message,
                    )
                    .await?
                {
                    journal.defer_delivery_until_completion(delivery);
                }
                None
            };
            if cancellation.is_cancelled() || binding.observation_retired().is_cancelled() {
                return Err(PrelaunchError::Other(Error::ObservationRetired));
            }
            let is_acp = matches!(
                runtime,
                ExternalRuntime::Acp(_) | ExternalRuntime::Native(NativeRuntime::Antigravity)
            );
            if !is_acp {
                materials.append_files_to_message();
            }
            let steering = steering::Steering::new(
                artifacts,
                scope,
                request.language,
                cancellation.clone(),
                inputs.clone(),
                request.task_id,
                material_root.clone(),
                root_resources.clone(),
                is_acp,
            );
            let bridge = owner
                .bridge(
                    &request,
                    host_tools,
                    material_root.join("mcp"),
                    history_delivery,
                )
                .await?;
            Ok((
                runtime,
                materials,
                journal,
                steering,
                bridge,
                deferred_history,
            ))
        }
        .await;
        let (runtime, mut materials, mut journal, mut steering, bridge, deferred_history) =
            match prepared {
                Ok(prepared) => prepared,
                Err(PrelaunchError::Rejected { code, message })
                    if !cancellation.is_cancelled()
                        && !binding.observation_retired().is_cancelled() =>
                {
                    return reject_prelaunch(isolated, binding, root_resources, code, message)
                        .await;
                }
                Err(PrelaunchError::Rejected { .. }) => {
                    seal_prelaunch(isolated, binding, root_resources).await?;
                    return Err(Error::ObservationRetired);
                }
                Err(PrelaunchError::Other(error)) => {
                    seal_prelaunch(isolated, binding, root_resources).await?;
                    return Err(error);
                }
            };
        *root_bridge = Some(bridge.clone());
        let title_source = request
            .content
            .display_text
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .unwrap_or(&request.content.text);
        let thread_title = maka_session_title::normalize(&unwrap_maka_mentions(title_source));
        let native_request = serde_json::json!({
            "kind":"execute", "runtime":request.settings.runtime, "cwd":cwd,
            "message":materials.message,
            "images":materials.images,
            "files":materials.files,
            "tools":bridge.definitions(),
        });
        let mut native_request = native_request.as_object().expect("worker request").clone();
        for (key, value) in [
            ("title", thread_title.as_deref()),
            ("model", request.settings.model.as_deref()),
            (
                "effort",
                request.settings.thinking_level.as_ref().map(|e| e.as_str()),
            ),
            ("instructions", request.instructions.as_deref()),
            ("resume", journal.native_session()),
        ] {
            if let Some(value) = value {
                native_request.insert(key.into(), value.into());
            }
        }
        // Reclaim per-turn attachment copies once root pipes and bridge have settled.
        if let Some(dir) = materials.handoff() {
            root_resources.record_materialized_dir(dir);
        }
        let tracker = Arc::new(ContextUsageTracker::new(output));
        let result = runtime::execute(
            runtime,
            &owner,
            cwd,
            native_request.into(),
            &mut journal,
            tracker.clone(),
            bridge,
            &mut steering,
            deferred_history,
            isolated,
        )
        .await;
        let (peak_used, final_used) = tracker.snapshot();
        if final_used > 0 {
            match journal.observe_context_usage(peak_used, final_used).await {
                Ok(true) => {
                    owner
                        .mark_memory_refresh_needed(&request.conversation_key)
                        .await;
                }
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(%error, "failed to persist external executor context usage checkpoint");
                }
            }
        }
        result
    }
}

struct ContextUsageTracker {
    inner: Arc<dyn OutputSink>,
    peak_used: std::sync::atomic::AtomicU64,
    final_used: std::sync::atomic::AtomicU64,
}

impl ContextUsageTracker {
    fn new(inner: Arc<dyn OutputSink>) -> Self {
        Self {
            inner,
            peak_used: std::sync::atomic::AtomicU64::new(0),
            final_used: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn snapshot(&self) -> (u64, u64) {
        (
            self.peak_used.load(std::sync::atomic::Ordering::Relaxed),
            self.final_used.load(std::sync::atomic::Ordering::Relaxed),
        )
    }
}

impl OutputSink for ContextUsageTracker {
    fn commentary(&self, completed_text: &str) {
        self.inner.commentary(completed_text);
    }
    fn current_plan_item(&self, item: Option<&str>) {
        self.inner.current_plan_item(item);
    }
    fn turn_usage(
        &self,
        usage: maka_agent_facts::executor::TurnUsage,
        model_time_ms: Option<u64>,
    ) -> BoxFuture<'_, Result<(), Error>> {
        self.inner.turn_usage(usage, model_time_ms)
    }
    fn emit(&self, output: maka_agent_facts::executor::Output) -> BoxFuture<'_, Result<(), Error>> {
        if let maka_agent_facts::executor::Output::ContextUsage(ref usage) = output {
            self.peak_used
                .fetch_max(usage.used, std::sync::atomic::Ordering::Relaxed);
            self.final_used
                .store(usage.used, std::sync::atomic::Ordering::Relaxed);
        }
        self.inner.emit(output)
    }
}

fn unwrap_maka_mentions(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("[@") {
        result.push_str(&rest[..start]);
        let after_bracket = &rest[start + 1..];
        if let Some(close_bracket) = after_bracket.find("](maka://") {
            let label = &after_bracket[..close_bracket];
            let after_scheme = &after_bracket[close_bracket + 2..];
            if !label.contains(['[', ']', '\n', '\r'])
                && let Some(close_paren) = after_scheme.find(')')
                && !after_scheme[..close_paren].chars().any(char::is_whitespace)
            {
                result.push_str(label);
                rest = &after_scheme[close_paren + 1..];
                continue;
            }
        }
        result.push_str("[@");
        rest = &rest[start + 2..];
    }
    result.push_str(rest);
    result
}

enum DiscoverWork {
    Runtime(ExternalRuntime),
    UsageLimits(ExternalRuntime),
}

const USAGE_LIMITS_TTL: Duration = Duration::from_secs(300);
const USAGE_LIMITS_MAX_ENTRIES: usize = 16;
const PROBE_FINISH_TIMEOUT: Duration = Duration::from_secs(5);

fn is_non_cacheable_probe_error(error: &Error) -> bool {
    matches!(
        error,
        Error::Cancelled
            | Error::Retired
            | Error::ObservationRetired
            | Error::CleanupUnconfirmed
            | Error::Unknown
    )
}

type UsageOutcome = Option<Result<Value, Error>>;

#[derive(Default)]
struct UsageLimitsCache {
    entries: BTreeMap<(String, ExternalRuntime), UsageEntry>,
}

#[derive(Default)]
struct UsageEntry {
    fingerprint: Option<probe_cache::ProbeFingerprint>,
    disk_hydrated: bool,
    value: Option<Value>,
    checked: Option<Instant>,
    in_flight: Option<tokio::sync::watch::Receiver<UsageOutcome>>,
}

impl UsageEntry {
    fn checked_within(&self, now: Instant, window: Duration) -> bool {
        self.checked
            .is_some_and(|checked| now.saturating_duration_since(checked) < window)
    }

    fn fingerprint_changed(&self, fingerprint: Option<&probe_cache::ProbeFingerprint>) -> bool {
        match (&self.fingerprint, fingerprint) {
            (Some(existing), Some(current)) => existing != current,
            (Some(_), None) => true,
            (None, Some(_)) => {
                self.value.is_some() || self.checked.is_some() || self.in_flight.is_some()
            }
            (None, None) => false,
        }
    }
}

enum UsageFastPath {
    Immediate(Value),
    Wait(tokio::sync::watch::Receiver<UsageOutcome>),
}

enum UsagePlan {
    Immediate(Value),
    StaleAndRefresh {
        value: Value,
        tx: tokio::sync::watch::Sender<UsageOutcome>,
    },
    Wait(tokio::sync::watch::Receiver<UsageOutcome>),
    FetchAndWait {
        tx: tokio::sync::watch::Sender<UsageOutcome>,
        rx: tokio::sync::watch::Receiver<UsageOutcome>,
    },
}

impl UsageLimitsCache {
    fn fast_path(
        &self,
        cwd: &str,
        runtime: &ExternalRuntime,
        now: Instant,
    ) -> Option<UsageFastPath> {
        let entry = self.entries.get(&(cwd.to_owned(), runtime.clone()))?;
        if let Some(rx) = &entry.in_flight {
            return Some(UsageFastPath::Wait(rx.clone()));
        }
        if entry.checked_within(now, USAGE_LIMITS_TTL)
            && let Some(value) = &entry.value
        {
            return Some(UsageFastPath::Immediate(value.clone()));
        }
        None
    }

    fn needs_hydration(
        &self,
        cwd: &str,
        runtime: &ExternalRuntime,
        fingerprint: Option<&probe_cache::ProbeFingerprint>,
    ) -> bool {
        let Some(entry) = self.entries.get(&(cwd.to_owned(), runtime.clone())) else {
            return true;
        };
        if entry.fingerprint.as_ref() != fingerprint {
            return true;
        }
        !entry.disk_hydrated
            && entry.value.is_none()
            && entry.checked.is_none()
            && entry.in_flight.is_none()
    }

    fn is_current_probe(
        &self,
        cwd: &str,
        runtime: &ExternalRuntime,
        tx: &tokio::sync::watch::Sender<UsageOutcome>,
    ) -> bool {
        self.entries
            .get(&(cwd.to_owned(), runtime.clone()))
            .is_some_and(|entry| {
                entry
                    .in_flight
                    .as_ref()
                    .is_some_and(|rx| rx.same_channel(&tx.subscribe()))
            })
    }

    fn prepare(
        &mut self,
        cwd: &str,
        runtime: ExternalRuntime,
        fingerprint: Option<probe_cache::ProbeFingerprint>,
        persisted_stale: Option<Value>,
        force_refresh: bool,
        now: Instant,
    ) -> UsagePlan {
        let key = (cwd.to_owned(), runtime);
        if let Some(entry) = self.entries.get_mut(&key)
            && entry.fingerprint_changed(fingerprint.as_ref())
        {
            *entry = UsageEntry {
                fingerprint: fingerprint.clone(),
                ..UsageEntry::default()
            };
        }
        if !force_refresh && let Some(stale) = persisted_stale {
            if !self.entries.contains_key(&key) {
                self.evict_if_full(now);
            }
            let entry = self.entries.entry(key.clone()).or_default();
            if !entry.disk_hydrated
                && entry.value.is_none()
                && entry.checked.is_none()
                && entry.in_flight.is_none()
            {
                entry.fingerprint = fingerprint.clone();
                entry.disk_hydrated = true;
                entry.value = Some(stale);
            }
        }

        if let Some(entry) = self.entries.get(&key)
            && let Some(rx) = &entry.in_flight
        {
            return UsagePlan::Wait(rx.clone());
        }
        if force_refresh {
            return self.start_fetch(key, fingerprint, now);
        }

        if let Some(entry) = self.entries.get_mut(&key) {
            if entry.checked_within(now, USAGE_LIMITS_TTL)
                && let Some(value) = &entry.value
            {
                return UsagePlan::Immediate(value.clone());
            }
            if entry.checked.is_none()
                && let Some(value) = entry.value.clone()
            {
                let (tx, rx) = tokio::sync::watch::channel(None);
                entry.fingerprint = fingerprint;
                entry.in_flight = Some(rx);
                return UsagePlan::StaleAndRefresh { value, tx };
            }
        }

        self.start_fetch(key, fingerprint, now)
    }

    fn start_fetch(
        &mut self,
        key: (String, ExternalRuntime),
        fingerprint: Option<probe_cache::ProbeFingerprint>,
        now: Instant,
    ) -> UsagePlan {
        if !self.entries.contains_key(&key) {
            self.evict_if_full(now);
        }
        let (tx, rx) = tokio::sync::watch::channel(None);
        let entry = self.entries.entry(key).or_default();
        entry.fingerprint = fingerprint;
        entry.in_flight = Some(rx.clone());
        UsagePlan::FetchAndWait { tx, rx }
    }

    fn evict_if_full(&mut self, now: Instant) {
        if self.entries.len() < USAGE_LIMITS_MAX_ENTRIES {
            return;
        }
        self.entries.retain(|_, entry| {
            entry.in_flight.is_some() || entry.checked_within(now, USAGE_LIMITS_TTL)
        });
        while self.entries.len() >= USAGE_LIMITS_MAX_ENTRIES {
            let Some(oldest_key) = self
                .entries
                .iter()
                .filter(|(_, entry)| entry.in_flight.is_none())
                .min_by_key(|(_, entry)| entry.checked)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.entries.remove(&oldest_key);
        }
    }

    fn complete(
        &mut self,
        cwd: &str,
        runtime: ExternalRuntime,
        fingerprint: Option<probe_cache::ProbeFingerprint>,
        tx: tokio::sync::watch::Sender<UsageOutcome>,
        result: Result<Value, Error>,
        now: Instant,
    ) {
        let key = (cwd.to_owned(), runtime);
        if let std::collections::btree_map::Entry::Occupied(mut occupied) = self.entries.entry(key)
            && occupied
                .get()
                .in_flight
                .as_ref()
                .is_some_and(|rx| rx.same_channel(&tx.subscribe()))
        {
            let cached = match &result {
                Ok(value) => Some(value.clone()),
                Err(error) if is_non_cacheable_probe_error(error) => None,
                Err(error) => {
                    tracing::warn!(
                        runtime = occupied.key().1.as_str(),
                        %error,
                        "External usage limits probe failed"
                    );
                    Some(
                        serde_json::to_value(
                            maka_agent_api::external::ExternalUsageLimits::Unavailable,
                        )
                        .expect("ExternalUsageLimits::Unavailable serialization"),
                    )
                }
            };
            let entry = occupied.get_mut();
            entry.in_flight = None;
            if let Some(value) = cached {
                entry.fingerprint = fingerprint;
                entry.disk_hydrated = true;
                entry.value = Some(value);
                entry.checked = Some(now);
            } else if entry.value.is_none() && entry.checked.is_none() {
                occupied.remove();
            }
        }
        let _ = tx.send(Some(result));
    }
}

#[cfg(test)]
fn test_scope(root_id: &str) -> ExecutorScope {
    ExecutorScope {
        root_id: root_id.into(),
        source: DataSource {
            state_domain: "test".into(),
            deployment: Uuid::from_u128(1),
            namespace: maka_plugin_core::composition::InstanceId(vec![Uuid::from_u128(2)]),
        },
        package: PackageRef {
            id: "test".into(),
            revision: "1".into(),
        },
    }
}

#[test]
fn persisted_catalog_basis_requires_the_original_runtime_command_and_scope() {
    const CODEX_AND_LOCAL_ACP: &str =
        "8757f67eaa00bf6cb2a8693b58adeab90498e68fb397f90dc383f701f009aad2";
    let scope = test_scope("root");
    let configuration = serde_json::from_value(serde_json::json!({
        "runtimes": { "codex": true, "claude": true, "antigravity": true },
        "acpAgents": { "local": { "name": "Local", "executable": "example" } }
    }))
    .unwrap();
    let mut current = Runtimes::resolve(Some(configuration), &scope).unwrap();
    let codex = ExternalRuntime::Native(NativeRuntime::Codex);
    let local = ExternalRuntime::Acp("local".into());
    assert_eq!(
        current.basis_for(&codex),
        "dae420d21a6f13ddd0c8c5ca6aa22789e35c7ad7469e60f44e456b3e581962bf"
    );
    let matches = |scope: &ExecutorScope, commands: &BTreeMap<_, _>, selected: &ExternalRuntime| {
        scope
            .matches_catalog_basis(commands, selected, CODEX_AND_LOCAL_ACP)
            .unwrap()
    };
    assert!(matches(&scope, &current.commands, &codex));
    assert!(matches(&scope, &current.commands, &local));
    assert!(!matches(
        &scope,
        &current.commands,
        &ExternalRuntime::Native(NativeRuntime::Claude)
    ));
    assert!(!matches(
        &test_scope("another-root"),
        &current.commands,
        &codex
    ));
    current
        .commands
        .get_mut(&codex)
        .unwrap()
        .args
        .push("changed".into());
    assert!(!matches(&scope, &current.commands, &codex));
}

#[cfg(test)]
mod probe_swr_tests {
    use super::*;
    use maka_event_log::{
        ROOT_MIGRATIONS, RootStore,
        root::{RootNamespaces, RootOwner},
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TestEnv {
        _dir: tempfile::TempDir,
        root_dir: PathBuf,
        root_id: String,
        store: Arc<RootStore>,
        binary: PathBuf,
        cwd: String,
    }

    impl TestEnv {
        async fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root_dir = dir.path().join("root");
            let root_owner = Arc::new(
                RootOwner::create(
                    &root_dir,
                    &RootNamespaces {
                        ownership: dir.path().join("ownership"),
                        control: dir.path().join("control"),
                    },
                )
                .unwrap(),
            );
            let root_id = root_owner.root_id().to_owned();
            let canonical_root = root_owner.canonical_path().to_owned();
            let store = Arc::new(RootStore::open(root_owner, ROOT_MIGRATIONS).await.unwrap());
            let binary = dir.path().join("stub-agy");
            std::fs::write(&binary, b"#!/bin/sh\necho v1\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            let cwd = dir.path().to_string_lossy().into_owned();
            Self {
                _dir: dir,
                root_dir: canonical_root,
                root_id,
                store,
                binary,
                cwd,
            }
        }

        fn external(&self, probe: TestProbe) -> Arc<External> {
            let scope = test_scope(&self.root_id);
            let configuration = serde_json::from_value(serde_json::json!({
                "runtimes": { "antigravity": true },
                "commands": { "antigravity": { "executable": self.binary } }
            }))
            .unwrap();
            let runtimes = Runtimes::resolve(Some(configuration), &scope).unwrap();
            let sessions = maka_host_runtime::storage::Storage::new(
                self.store.clone(),
                "test/".into(),
                maka_plugin_core::storage::Namespace::new(
                    "maka.agent.external",
                    maka_plugin_core::scope::Scope::Profile,
                )
                .unwrap(),
            );
            Arc::new(External {
                scope,
                runtimes: tokio::sync::watch::channel(Arc::new(runtimes)).0,
                active_acp_protocols: Arc::new(std::sync::RwLock::new(BTreeMap::new())),
                acp_protocol_listeners: std::sync::Mutex::new(BTreeMap::new()),
                queries: Arc::default(),
                catalog: tokio::sync::Mutex::new(Catalog::default()),
                catalog_changes: tokio::sync::watch::channel(()).0,
                usage_limits: tokio::sync::Mutex::new(UsageLimitsCache::default()),
                probe_cache: Arc::new(probe_cache::ProbeCache::new(
                    self.root_dir.clone(),
                    self.root_id.clone(),
                )),
                probe_tasks: tokio_util::task::TaskTracker::new(),
                test_probe: Some(probe),
                agy_update: Default::default(),
                stop: CancellationToken::new(),
                endpoints: tokio::sync::Mutex::new(BTreeMap::new()),
                codex_maka_section: Arc::new(tokio::sync::Mutex::new(None)),
                root: self.store.clone(),
                sessions,
                activation: "1".into(),
            })
        }
    }

    fn catalog_value(model_id: &str) -> Value {
        serde_json::json!({
            "runtime": "antigravity",
            "installation": {"kind": "available"},
            "authentication": {"kind": "unknown", "source": "agy models"},
            "models": {
                "kind": "ok",
                "models": [
                    {"id": model_id, "displayName": model_id}
                ]
            }
        })
    }

    fn usage_value(used_percent: f64) -> Value {
        serde_json::json!({
            "kind": "ready",
            "limits": [
                {
                    "kind": "window",
                    "label": "Gemini",
                    "period": {"kind": "duration", "seconds": 18000},
                    "resetsAt": 1700000000u64,
                    "usedPercent": used_percent,
                    "models": ["Gemini 3 Pro"]
                }
            ]
        })
    }

    #[tokio::test]
    async fn cold_restart_serves_stale_under_50ms_with_refreshing_and_singleflights_followup() {
        let env = TestEnv::new().await;
        let runtime = ExternalRuntime::Native(NativeRuntime::Antigravity);

        let ext1 = env.external(Arc::new(|_, work, _| {
            Box::pin(async move {
                match work {
                    DiscoverWork::Runtime(_) => Ok(catalog_value("model-v1")),
                    DiscoverWork::UsageLimits(_) => Ok(usage_value(10.0)),
                }
            })
        }));
        let (vals, _, _) = ext1
            .catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Resolve,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(vals[0]["models"]["models"][0]["id"], "model-v1");
        let usage = ext1
            .usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                false,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(usage["limits"][0]["usedPercent"], 10.0);
        assert!(usage.get("refreshing").is_none());
        ext1.finish().await.unwrap();

        let catalog_probes = Arc::new(AtomicUsize::new(0));
        let usage_probes = Arc::new(AtomicUsize::new(0));
        let cp = catalog_probes.clone();
        let up = usage_probes.clone();
        let ext2 = env.external(Arc::new(move |_, work, cancel| {
            let cp = cp.clone();
            let up = up.clone();
            Box::pin(async move {
                tokio::select! {
                    () = cancel.cancelled() => return Err(Error::Cancelled),
                    () = tokio::time::sleep(Duration::from_millis(200)) => {}
                }
                match work {
                    DiscoverWork::Runtime(_) => {
                        cp.fetch_add(1, Ordering::SeqCst);
                        Ok(catalog_value("model-v2"))
                    }
                    DiscoverWork::UsageLimits(_) => {
                        up.fetch_add(1, Ordering::SeqCst);
                        Ok(usage_value(42.0))
                    }
                }
            })
        }));

        let mut changes = ext2.catalog_changes();
        changes.borrow_and_update();

        let started = Instant::now();
        let (c1, c2) = tokio::join!(
            ext2.catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Refresh,
                CancellationToken::new()
            ),
            ext2.catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Refresh,
                CancellationToken::new()
            ),
        );
        let u1 = ext2
            .usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                false,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(50),
            "cold SWR hit took {elapsed:?}"
        );
        for res in [c1, c2] {
            let (vals, refreshing, _) = res.unwrap();
            assert!(refreshing);
            assert_eq!(vals[0]["models"]["models"][0]["id"], "model-v1");
        }
        assert_eq!(u1["limits"][0]["usedPercent"], 10.0);
        assert_eq!(u1["refreshing"], true);

        let (u2, u3) = tokio::join!(
            ext2.usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                false,
                CancellationToken::new()
            ),
            ext2.usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                false,
                CancellationToken::new()
            ),
        );
        for res in [u2, u3] {
            let value = res.unwrap();
            assert_eq!(value["limits"][0]["usedPercent"], 42.0);
            assert!(value.get("refreshing").is_none());
        }

        tokio::time::timeout(Duration::from_secs(2), changes.changed())
            .await
            .expect("catalog_changes notification")
            .unwrap();
        let (resolved, refreshing, _) = ext2
            .catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Resolve,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!refreshing);
        assert_eq!(resolved[0]["models"]["models"][0]["id"], "model-v2");
        assert_eq!(catalog_probes.load(Ordering::SeqCst), 1);
        assert_eq!(usage_probes.load(Ordering::SeqCst), 1);
        ext2.finish().await.unwrap();

        let ext3 = env.external(Arc::new(|_, _, cancel| {
            Box::pin(async move {
                cancel.cancelled().await;
                Err(Error::Cancelled)
            })
        }));
        let (vals3, _, _) = ext3
            .catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Refresh,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(vals3[0]["models"]["models"][0]["id"], "model-v2");
        let u_persisted = ext3
            .usage_limits(env.cwd.clone(), runtime, false, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(u_persisted["limits"][0]["usedPercent"], 42.0);
        assert_eq!(u_persisted["refreshing"], true);
        ext3.finish().await.unwrap();
    }

    #[tokio::test]
    async fn hot_path_hits_memory_without_disk_scan_and_detects_changes_on_refresh_or_restart() {
        let env = TestEnv::new().await;
        let runtime = ExternalRuntime::Native(NativeRuntime::Antigravity);
        let probes = Arc::new(AtomicUsize::new(0));
        let p_count = probes.clone();

        let ext1 = env.external(Arc::new(move |_, work, _| {
            let p_count = p_count.clone();
            Box::pin(async move {
                let n = p_count.fetch_add(1, Ordering::SeqCst);
                match work {
                    DiscoverWork::Runtime(_) => Ok(catalog_value(&format!("model-{n}"))),
                    DiscoverWork::UsageLimits(_) => Ok(usage_value(10.0 + n as f64)),
                }
            })
        }));
        ext1.catalog(
            env.cwd.clone(),
            Some(runtime.clone()),
            catalog::Read::Resolve,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        ext1.usage_limits(
            env.cwd.clone(),
            runtime.clone(),
            false,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(probes.load(Ordering::SeqCst), 2);
        let cache_file = ext1.probe_cache.file_path();

        std::fs::write(&env.binary, b"#!/bin/sh\necho upgraded-v2\n").unwrap();
        let (hot_vals, hot_refreshing, _) = ext1
            .catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Refresh,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!hot_refreshing);
        assert_eq!(hot_vals[0]["models"]["models"][0]["id"], "model-0");
        let hot_usage = ext1
            .usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                false,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(hot_usage["limits"][0]["usedPercent"], 11.0);
        assert_eq!(probes.load(Ordering::SeqCst), 2);

        let forced_usage = ext1
            .usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                true,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(forced_usage["limits"][0]["usedPercent"], 12.0);
        ext1.status(
            env.cwd.clone(),
            Some(runtime.clone()),
            true,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(probes.load(Ordering::SeqCst), 4);

        let reforced = ext1
            .usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                true,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(reforced["limits"][0]["usedPercent"], 14.0);
        ext1.status(
            env.cwd.clone(),
            Some(runtime.clone()),
            true,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(probes.load(Ordering::SeqCst), 6);
        ext1.finish().await.unwrap();

        std::fs::write(&env.binary, b"#!/bin/sh\necho upgraded-v3\n").unwrap();
        let ext2 = env.external(Arc::new(|_, work, _| {
            Box::pin(async move {
                match work {
                    DiscoverWork::Runtime(_) => Ok(catalog_value("new-model")),
                    DiscoverWork::UsageLimits(_) => Ok(usage_value(55.0)),
                }
            })
        }));
        let (vals, refreshing, _) = ext2
            .catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Refresh,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(refreshing);
        assert_eq!(vals[0]["models"]["models"][0]["id"], "model-5");
        let (updated, refreshing, _) = ext2
            .catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Resolve,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!refreshing);
        assert_eq!(updated[0]["models"]["models"][0]["id"], "new-model");
        let usage = ext2
            .usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                false,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(usage["limits"][0]["usedPercent"], 55.0);
        assert!(usage.get("refreshing").is_none());
        ext2.finish().await.unwrap();

        std::fs::write(&cache_file, b"{{corrupt").unwrap();
        let ext3 = env.external(Arc::new(|_, work, _| {
            Box::pin(async move {
                match work {
                    DiscoverWork::Runtime(_) => Ok(catalog_value("repaired")),
                    DiscoverWork::UsageLimits(_) => Ok(usage_value(66.0)),
                }
            })
        }));
        let repaired_usage = ext3
            .usage_limits(env.cwd.clone(), runtime, false, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(repaired_usage["limits"][0]["usedPercent"], 66.0);
        ext3.finish().await.unwrap();
    }

    #[tokio::test]
    async fn probe_failure_exposes_error_without_overwriting_valid_disk_snapshot() {
        let env = TestEnv::new().await;
        let runtime = ExternalRuntime::Native(NativeRuntime::Antigravity);

        let ext1 = env.external(Arc::new(|_, work, _| {
            Box::pin(async move {
                match work {
                    DiscoverWork::Runtime(_) => Ok(catalog_value("good-model")),
                    DiscoverWork::UsageLimits(_) => Ok(usage_value(33.0)),
                }
            })
        }));
        ext1.catalog(
            env.cwd.clone(),
            Some(runtime.clone()),
            catalog::Read::Resolve,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        ext1.usage_limits(
            env.cwd.clone(),
            runtime.clone(),
            false,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        ext1.finish().await.unwrap();

        let usage_probes = Arc::new(AtomicUsize::new(0));
        let usage_started = Arc::new(tokio::sync::Notify::new());
        let (release_tx, release_rx) = tokio::sync::watch::channel(false);
        let (up, us) = (usage_probes.clone(), usage_started.clone());
        let ext2 = env.external(Arc::new(move |_, work, cancel| {
            let (up, us, mut rx) = (up.clone(), us.clone(), release_rx.clone());
            Box::pin(async move {
                match work {
                    DiscoverWork::Runtime(_) => Ok(serde_json::json!({
                        "runtime": "antigravity",
                        "installation": {"kind": "available"},
                        "authentication": {"kind": "unknown"},
                        "models": {"kind": "error", "detail": "network timeout"}
                    })),
                    DiscoverWork::UsageLimits(_) => {
                        up.fetch_add(1, Ordering::SeqCst);
                        us.notify_one();
                        tokio::select! {
                            biased;
                            () = cancel.cancelled() => return Err(Error::Cancelled),
                            res = rx.wait_for(|&open| open) => if res.is_err() { return Err(Error::Cancelled); }
                        }
                        Err(Error::Provider("probe failed".into()))
                    }
                }
            })
        }));
        tokio::time::timeout(Duration::from_secs(5), async {
            let stale = ext2
                .usage_limits(
                    env.cwd.clone(),
                    runtime.clone(),
                    false,
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(stale["limits"][0]["usedPercent"], 33.0);
            assert_eq!(stale["refreshing"], true);
            usage_started.notified().await;

            let mut followup = std::pin::pin!(ext2.usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                false,
                CancellationToken::new(),
            ));
            let mut followup2 = std::pin::pin!(ext2.usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                false,
                CancellationToken::new(),
            ));
            park_on_pending(&mut followup).await;
            park_on_pending(&mut followup2).await;
            let _ = release_tx.send(true);

            for res in [followup.await, followup2.await] {
                assert!(matches!(res, Err(Error::Provider(ref msg)) if msg == "probe failed"));
            }

            let after_fast_failure = ext2
                .usage_limits(
                    env.cwd.clone(),
                    runtime.clone(),
                    false,
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(after_fast_failure["kind"], "unavailable");
            assert_eq!(usage_probes.load(Ordering::SeqCst), 1);
        })
        .await
        .expect("probe failure SWR test timed out");

        ext2.catalog(
            env.cwd.clone(),
            Some(runtime.clone()),
            catalog::Read::Resolve,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        ext2.finish().await.unwrap();

        let ext3 = env.external(Arc::new(|_, _, cancel| {
            Box::pin(async move {
                cancel.cancelled().await;
                Err(Error::Cancelled)
            })
        }));
        let (vals, _, _) = ext3
            .catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Refresh,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(vals[0]["models"]["models"][0]["id"], "good-model");
        let usage = ext3
            .usage_limits(env.cwd.clone(), runtime, false, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(usage["limits"][0]["usedPercent"], 33.0);
        assert_eq!(usage["refreshing"], true);
        ext3.finish().await.unwrap();
    }

    #[test]
    fn usage_limits_cache_steady_state_expiry_fetches_live_without_double_ttl() {
        let mut cache = UsageLimitsCache::default();
        let runtime = ExternalRuntime::Native(NativeRuntime::Antigravity);
        let t0 = Instant::now();

        let tx1 = match cache.prepare(
            "cwd",
            runtime.clone(),
            None,
            Some(usage_value(10.0)),
            false,
            t0,
        ) {
            UsagePlan::StaleAndRefresh { value, tx } => {
                assert_eq!(value["limits"][0]["usedPercent"], 10.0);
                tx
            }
            _ => panic!("expected StaleAndRefresh"),
        };
        assert!(matches!(
            cache.fast_path("cwd", &runtime, t0),
            Some(UsageFastPath::Wait(_))
        ));

        cache.complete("cwd", runtime.clone(), None, tx1, Ok(usage_value(20.0)), t0);
        let t_hot = t0 + Duration::from_secs(5);
        assert!(matches!(
            cache.fast_path("cwd", &runtime, t_hot),
            Some(UsageFastPath::Immediate(val)) if val["limits"][0]["usedPercent"] == 20.0
        ));

        let (tx_force, _) =
            expect_fetch(cache.prepare("cwd", runtime.clone(), None, None, true, t_hot));
        assert!(matches!(
            cache.fast_path("cwd", &runtime, t_hot),
            Some(UsageFastPath::Wait(_))
        ));
        assert!(matches!(
            cache.prepare("cwd", runtime.clone(), None, None, false, t_hot),
            UsagePlan::Wait(_)
        ));
        assert!(matches!(
            cache.prepare("cwd", runtime.clone(), None, None, true, t_hot),
            UsagePlan::Wait(_)
        ));
        cache.complete(
            "cwd",
            runtime.clone(),
            None,
            tx_force,
            Err(Error::Cancelled),
            t_hot + Duration::from_secs(1),
        );
        assert!(matches!(
            cache.fast_path("cwd", &runtime, t0 + USAGE_LIMITS_TTL - Duration::from_secs(1)),
            Some(UsageFastPath::Immediate(val)) if val["limits"][0]["usedPercent"] == 20.0
        ));

        let expired = t0 + USAGE_LIMITS_TTL + Duration::from_secs(1);
        assert!(cache.fast_path("cwd", &runtime, expired).is_none());
        assert!(matches!(
            cache.prepare("cwd", runtime.clone(), None, None, false, expired),
            UsagePlan::FetchAndWait { .. }
        ));
        assert!(matches!(
            cache.prepare("cwd", runtime, None, None, false, expired),
            UsagePlan::Wait(_)
        ));
    }

    #[tokio::test]
    async fn mid_probe_binary_upgrade_discards_stale_probe() {
        let env = TestEnv::new().await;
        let runtime = ExternalRuntime::Native(NativeRuntime::Antigravity);

        let v1_started = Arc::new(tokio::sync::Notify::new());
        let v1_release = Arc::new(tokio::sync::Notify::new());
        let call_num = Arc::new(AtomicUsize::new(0));
        let s = v1_started.clone();
        let r = v1_release.clone();
        let cn = call_num.clone();

        let ext = env.external(Arc::new(move |_, work, _| {
            let s = s.clone();
            let r = r.clone();
            let cn = cn.clone();
            Box::pin(async move {
                match work {
                    DiscoverWork::Runtime(_) => {
                        if cn.fetch_add(1, Ordering::SeqCst) == 0 {
                            s.notify_one();
                            r.notified().await;
                            Ok(catalog_value("stale-v1"))
                        } else {
                            Ok(catalog_value("fresh-v2"))
                        }
                    }
                    DiscoverWork::UsageLimits(_) => Ok(usage_value(50.0)),
                }
            })
        }));

        ext.catalog(
            env.cwd.clone(),
            Some(runtime.clone()),
            catalog::Read::Refresh,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        v1_started.notified().await;

        std::fs::write(&env.binary, b"#!/bin/sh\necho upgraded-v2\n").unwrap();
        ext.status(
            env.cwd.clone(),
            Some(runtime.clone()),
            true,
            CancellationToken::new(),
        )
        .await
        .unwrap();

        v1_release.notify_one();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let (after_stale, _, _) = ext
            .catalog(
                env.cwd.clone(),
                Some(runtime),
                catalog::Read::Snapshot,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(after_stale[0]["models"]["models"][0]["id"], "fresh-v2");
        ext.finish().await.unwrap();
    }

    #[tokio::test]
    async fn finish_cancels_in_flight_and_bounds_wedged_probe_to_5s() {
        let env = TestEnv::new().await;
        let runtime = ExternalRuntime::Native(NativeRuntime::Antigravity);

        let ext1 = env.external(Arc::new(|_, work, _| {
            Box::pin(async move {
                match work {
                    DiscoverWork::Runtime(_) => Ok(catalog_value("cached-model")),
                    DiscoverWork::UsageLimits(_) => Ok(usage_value(25.0)),
                }
            })
        }));
        ext1.usage_limits(
            env.cwd.clone(),
            runtime.clone(),
            false,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        ext1.finish().await.unwrap();

        let ext_cancel = env.external(Arc::new(|_, _, cancel| {
            Box::pin(async move {
                tokio::select! {
                    () = cancel.cancelled() => Err(Error::Cancelled),
                    () = tokio::time::sleep(Duration::from_secs(10)) => Ok(usage_value(99.0)),
                }
            })
        }));
        ext_cancel
            .usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                false,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let cancel_started = Instant::now();
        ext_cancel.finish().await.unwrap();
        assert!(cancel_started.elapsed() < Duration::from_millis(500));

        let probe_started = Arc::new(tokio::sync::Notify::new());
        let ps = probe_started.clone();
        let ext_wedged = env.external(Arc::new(move |_, _, _| {
            let ps = ps.clone();
            Box::pin(async move {
                ps.notify_one();
                std::future::pending::<Result<Value, Error>>().await
            })
        }));
        let stale = ext_wedged
            .usage_limits(env.cwd.clone(), runtime, false, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(stale["limits"][0]["usedPercent"], 25.0);
        probe_started.notified().await;

        let started = Instant::now();
        let result = tokio::time::timeout(Duration::from_secs(8), ext_wedged.finish())
            .await
            .expect("finish must stay bounded");
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_secs(7));
    }

    fn expect_fetch(
        plan: UsagePlan,
    ) -> (
        tokio::sync::watch::Sender<UsageOutcome>,
        tokio::sync::watch::Receiver<UsageOutcome>,
    ) {
        match plan {
            UsagePlan::FetchAndWait { tx, rx } => (tx, rx),
            _ => panic!("expected FetchAndWait"),
        }
    }

    fn seed_usage(
        c: &mut UsageLimitsCache,
        cwd: &str,
        force: bool,
        t: (Instant, Instant),
        res: Result<Value, Error>,
    ) {
        let rt = ExternalRuntime::Native(NativeRuntime::Antigravity);
        let (tx, _) = expect_fetch(c.prepare(cwd, rt.clone(), None, None, force, t.0));
        c.complete(cwd, rt, None, tx, res, t.1);
    }

    async fn park_on_pending<F: std::future::Future + Unpin>(fut: &mut F) {
        std::future::poll_fn(|cx| {
            assert!(
                std::pin::Pin::new(&mut *fut).poll(cx).is_pending(),
                "expected waiter to park on in-flight probe"
            );
            std::task::Poll::Ready(())
        })
        .await;
    }

    #[test]
    fn usage_limits_cache_evict_if_full_bounds_unexpired_and_preserves_in_flight() {
        let mut c = UsageLimitsCache::default();
        let rt = ExternalRuntime::Native(NativeRuntime::Antigravity);
        let (sec, ok) = (Duration::from_secs, |p| Ok(usage_value(p)));
        let t0 = Instant::now();
        let t_base = t0 + sec(20);

        for id in 0..USAGE_LIMITS_MAX_ENTRIES {
            let cwd = format!("cwd-{id:02}");
            let t = (
                t0 + sec(id as u64),
                t_base + sec((USAGE_LIMITS_MAX_ENTRIES - 1 - id) as u64),
            );
            seed_usage(&mut c, &cwd, false, t, ok(id as f64));
        }

        let t_ref = t_base + sec(20);
        let (prot_tx, mut prot_rx) =
            expect_fetch(c.prepare("cwd-15", rt.clone(), None, None, true, t_ref));

        let stale = Some(usage_value(99.0));
        let UsagePlan::StaleAndRefresh { tx: tx_s, .. } =
            c.prepare("cwd-new-0", rt.clone(), None, stale, false, t_ref + sec(1))
        else {
            panic!("expected StaleAndRefresh");
        };
        c.complete(
            "cwd-new-0",
            rt.clone(),
            None,
            tx_s,
            ok(100.0),
            t_ref + sec(2),
        );
        seed_usage(
            &mut c,
            "cwd-new-1",
            false,
            (t_ref + sec(3), t_ref + sec(4)),
            ok(101.0),
        );

        let t_chk = t_ref + sec(5);
        let pct = |c: &UsageLimitsCache, cwd: &str, t| match c.fast_path(cwd, &rt, t) {
            Some(UsageFastPath::Immediate(v)) => v["limits"][0]["usedPercent"].as_f64(),
            _ => None,
        };
        for id in 0..(USAGE_LIMITS_MAX_ENTRIES - 1) {
            let expected = (id != 13 && id != 14).then_some(id as f64);
            assert_eq!(pct(&c, &format!("cwd-{id:02}"), t_chk), expected);
        }
        assert!(matches!(
            c.fast_path("cwd-15", &rt, t_chk),
            Some(UsageFastPath::Wait(_))
        ));
        assert_eq!(pct(&c, "cwd-new-0", t_chk), Some(100.0));
        assert_eq!(pct(&c, "cwd-new-1", t_chk), Some(101.0));

        c.complete(
            "cwd-15",
            rt.clone(),
            None,
            prot_tx,
            ok(77.0),
            t_chk + sec(1),
        );
        let got = prot_rx.borrow_and_update().clone().unwrap().unwrap();
        assert_eq!(got["limits"][0]["usedPercent"], 77.0);
        assert_eq!(pct(&c, "cwd-15", t_chk + sec(2)), Some(77.0));
    }

    #[tokio::test]
    async fn usage_limits_singleflight_and_caller_cancellation_isolation() {
        let env = TestEnv::new().await;
        let rt = ExternalRuntime::Native(NativeRuntime::Antigravity);
        let probes = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(tokio::sync::Notify::new());
        let (release_tx, release_rx) = tokio::sync::watch::channel(0usize);
        let (p, s) = (probes.clone(), started.clone());

        let ext = env.external(Arc::new(move |_, work, cancel| {
            let (p, s, mut rx) = (p.clone(), s.clone(), release_rx.clone());
            Box::pin(async move {
                match work {
                    DiscoverWork::Runtime(_) => Ok(catalog_value("m1")),
                    DiscoverWork::UsageLimits(_) => {
                        let n = p.fetch_add(1, Ordering::SeqCst) + 1;
                        s.notify_one();
                        tokio::select! {
                            biased;
                            () = cancel.cancelled() => return Err(Error::Cancelled),
                            res = rx.wait_for(|&allowed| allowed >= n) => if res.is_err() { return Err(Error::Cancelled); }
                        }
                        assert!(!cancel.is_cancelled());
                        Ok(usage_value(44.0 * n as f64))
                    }
                }
            })
        }));

        tokio::time::timeout(Duration::from_secs(5), async {
            let cancel_tok = CancellationToken::new();
            let cancelled = tokio::spawn({
                let (ext, cwd, rt, tok) =
                    (ext.clone(), env.cwd.clone(), rt.clone(), cancel_tok.clone());
                async move { ext.usage_limits(cwd, rt, false, tok).await }
            });
            started.notified().await;

            let call =
                || ext.usage_limits(env.cwd.clone(), rt.clone(), false, CancellationToken::new());
            let (mut w1, mut w2) = (std::pin::pin!(call()), std::pin::pin!(call()));
            park_on_pending(&mut w1).await;
            park_on_pending(&mut w2).await;

            cancel_tok.cancel();
            assert!(matches!(cancelled.await.unwrap(), Err(Error::Cancelled)));

            let _ = release_tx.send(1);
            assert_eq!(w1.await.unwrap()["limits"][0]["usedPercent"], 44.0);
            assert_eq!(w2.await.unwrap()["limits"][0]["usedPercent"], 44.0);
            assert_eq!(probes.load(Ordering::SeqCst), 1);

            let forced = tokio::spawn({
                let (ext, cwd, rt) = (ext.clone(), env.cwd.clone(), rt.clone());
                async move {
                    ext.usage_limits(cwd, rt, true, CancellationToken::new())
                        .await
                }
            });
            started.notified().await;

            let mut passive = std::pin::pin!(call());
            park_on_pending(&mut passive).await;

            let _ = release_tx.send(2);
            assert_eq!(
                forced.await.unwrap().unwrap()["limits"][0]["usedPercent"],
                88.0
            );
            assert_eq!(passive.await.unwrap()["limits"][0]["usedPercent"], 88.0);
            assert_eq!(probes.load(Ordering::SeqCst), 2);
        })
        .await
        .expect("singleflight test timed out");
        ext.finish().await.unwrap();
    }
}
