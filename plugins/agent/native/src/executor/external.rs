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
use maka_agent_api::executor::{
    ExternalConfiguration, ExternalRuntime, NativeCommand, NativeRuntime,
};
use maka_agent_ports::executor::RootSettlementOwner;
use maka_agent_ports::executor::{Outcome, Request};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

mod agy;
mod agy_acp;
pub mod agy_front;
mod attachments;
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
const PRESENTATION_VERSION: u32 = 3;
const AGY_ACP_VERSION: u32 = 5;
const CONTEXT_VERSION: u32 = 6;
const SESSION_TITLE_VERSION: u32 = 7;
pub(crate) use history::Inputs;
pub(crate) use tools::{HostEffects, HostTools};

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
            2 | PRESENTATION_VERSION | AGY_ACP_VERSION | CONTEXT_VERSION | SESSION_TITLE_VERSION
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

#[cfg(windows)]
#[derive(Default)]
struct AgyUpdateState {
    in_flight: bool,
    last_attempt: Option<Instant>,
}

#[cfg(test)]
type TestProbe = Arc<
    dyn Fn(String, DiscoverWork, CancellationToken) -> BoxFuture<'static, Result<Value, Error>>
        + Send
        + Sync,
>;

pub(crate) struct External {
    commands: BTreeMap<ExternalRuntime, NativeCommand>,
    names: BTreeMap<ExternalRuntime, String>,
    active_acp_protocols: std::sync::RwLock<BTreeMap<maka_agent_facts::durable::RunId, u8>>,
    queries: Arc<maka_plugin_core::work::resources::Resources>,
    catalog: tokio::sync::Mutex<Catalog>,
    catalog_changes: tokio::sync::watch::Sender<()>,
    usage_limits: tokio::sync::Mutex<UsageLimitsCache>,
    probe_cache: Arc<probe_cache::ProbeCache>,
    probe_tasks: tokio_util::task::TaskTracker,
    #[cfg(test)]
    test_probe: Option<TestProbe>,
    #[cfg(windows)]
    agy_update: std::sync::Mutex<AgyUpdateState>,
    stop: CancellationToken,
    endpoints: tokio::sync::Mutex<BTreeMap<(String, ExternalRuntime), Arc<mcp::Endpoint>>>,
    root: Arc<RootStore>,
    sessions: maka_host_runtime::storage::Storage,
    package: String,
    activation: String,
    pub basis: String,
}
impl External {
    pub fn capture(
        context: &NativeContext,
        configuration: &ExternalConfiguration,
    ) -> Result<Arc<Self>, String> {
        let persistence = context
            .persistence()
            .ok_or("External agents require persistence")?;
        let mut commands = BTreeMap::new();
        let mut names = BTreeMap::new();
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
            let key = ExternalRuntime::Native(runtime);
            commands.insert(key.clone(), command);
            names.insert(key, runtime.name().into());
        }
        for (id, agent) in &configuration.acp_agents {
            agent.validate(id)?;
            if agent.enabled {
                let key = ExternalRuntime::Acp(id.clone());
                commands.insert(key.clone(), agent.as_command());
                names.insert(key, agent.name.clone());
            }
        }
        let root = persistence
            .store()
            .owned_root()
            .map_err(|error| error.to_string())?;
        let basis = hex::encode(Sha256::digest(
            serde_json::to_vec(&(
                "maka.native-external-basis.v2",
                root.root_id(),
                &persistence.source().state_domain,
                persistence.source().deployment,
                context.activation().instance(),
                context.package(),
                &commands,
            ))
            .map_err(|e| e.to_string())?,
        ));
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
            commands,
            names,
            active_acp_protocols: std::sync::RwLock::new(BTreeMap::new()),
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
            #[cfg(windows)]
            agy_update: std::sync::Mutex::new(AgyUpdateState::default()),
            stop: CancellationToken::new(),
            endpoints: tokio::sync::Mutex::new(BTreeMap::new()),
            root: persistence.store().clone(),
            package: context.package().id.clone(),
            activation: context.activation().epoch().to_string(),
            basis,
        }))
    }
    pub(crate) fn source_identity(&self) -> maka_agent_facts::executor::Binding {
        maka_agent_facts::executor::Binding {
            executor_id: "external"
                .to_owned()
                .try_into()
                .expect("external executor identity"),
            package_id: self.package.clone(),
            entry_id: "external".into(),
            activation: self.activation.clone(),
        }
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
        self.commands.contains_key(runtime)
    }
    pub(super) fn display_name(&self, runtime: &ExternalRuntime) -> String {
        self.names
            .get(runtime)
            .cloned()
            .unwrap_or_else(|| runtime.as_str().to_owned())
    }
    pub(super) fn set_active_acp_protocol(
        &self,
        run_id: maka_agent_facts::durable::RunId,
        version: u8,
    ) {
        self.active_acp_protocols
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(run_id, version);
    }
    pub(super) fn clear_active_acp_protocol(&self, run_id: maka_agent_facts::durable::RunId) {
        self.active_acp_protocols
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&run_id);
    }
    pub(super) fn has_acp_runtime(&self, id: &str) -> bool {
        self.commands
            .contains_key(&ExternalRuntime::Acp(id.to_owned()))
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
        let command = self.commands.get(runtime)?;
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
            .commands
            .keys()
            .filter(|runtime| {
                selected
                    .as_ref()
                    .is_none_or(|selected| selected == *runtime)
            })
            .cloned()
            .collect();
        let mut fingerprints: BTreeMap<ExternalRuntime, Option<probe_cache::ProbeFingerprint>> =
            BTreeMap::new();
        let mut persisted_stale: BTreeMap<ExternalRuntime, Value> = BTreeMap::new();
        if read != catalog::Read::Snapshot {
            for runtime in &runtimes {
                let fp = self.probe_fingerprint(runtime, &cwd).await;
                fingerprints.insert(runtime.clone(), fp);
            }
            if !force_refresh {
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
                    if let Some(snapshot) = self.probe_cache.get_catalog(&fp).await {
                        persisted_stale.insert(runtime, snapshot);
                    }
                }
            }
        }
        let mut changes = self.catalog_changes();
        let mut cache = self.catalog.lock().await;
        cache.failure()?;
        if cancellation.is_cancelled() || self.stop.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if force_refresh {
            cache.invalidate();
        }
        if read != catalog::Read::Snapshot {
            cache.prepare_cwd(&cwd);
            for runtime in &runtimes {
                let fp = fingerprints.get(runtime).cloned().flatten();
                cache.reconcile_fingerprint(runtime, fp.as_ref());
                if !force_refresh && let Some(snapshot) = persisted_stale.remove(runtime) {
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
            read != catalog::Read::Snapshot,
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
                            self.commands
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
        let fingerprint = self.probe_fingerprint(&runtime, &cwd).await;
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
        let mut completion = {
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
                UsagePlan::StaleAndRefresh { value, tx } => {
                    self.spawn_usage_limits_probe(cwd.clone(), runtime, fingerprint, tx);
                    return Ok(value);
                }
                UsagePlan::Wait(rx) => rx,
                UsagePlan::FetchAndWait { tx, rx } => {
                    self.spawn_usage_limits_probe(cwd.clone(), runtime, fingerprint, tx);
                    rx
                }
            }
        };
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
                match work_kind {
                    DiscoverWork::Runtime(runtime) => {
                        let name = owner.display_name(&runtime);
                        discovery::discover_runtime(
                            &owner.commands,
                            &name,
                            &cwd,
                            runtime,
                            cancel.clone(),
                        )
                        .await
                    }
                    DiscoverWork::UsageLimits(runtime) => {
                        discovery::usage_limits(&owner.commands, &cwd, runtime, cancel.clone())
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
        endpoint.bind(tools, directory)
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
    #[cfg(windows)]
    fn maybe_update_antigravity(self: &Arc<Self>, cwd: &str) {
        if self.stop.is_cancelled() {
            return;
        }
        let Some(config) = self
            .commands
            .get(&ExternalRuntime::Native(NativeRuntime::Antigravity))
        else {
            return;
        };
        {
            let state = self
                .agy_update
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.in_flight
                || state
                    .last_attempt
                    .is_some_and(|at| at.elapsed() < agy::UPDATE_INTERVAL)
            {
                return;
            }
        }
        if agy::auto_update_disabled(config) {
            return;
        }
        let Ok(mut ticket) = self.queries.reserve() else {
            return;
        };
        {
            let mut state = self
                .agy_update
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.in_flight
                || state
                    .last_attempt
                    .is_some_and(|at| at.elapsed() < agy::UPDATE_INTERVAL)
            {
                return;
            }
            state.in_flight = true;
        }
        let config = config.clone();
        let owner = self.clone();
        let cwd = cwd.to_owned();
        tokio::spawn(async move {
            ticket.start();
            struct ClearInFlight(Arc<External>);
            impl Drop for ClearInFlight {
                fn drop(&mut self) {
                    let mut state = self
                        .0
                        .agy_update
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    state.in_flight = false;
                    state.last_attempt = Some(Instant::now());
                }
            }
            let _clear = ClearInFlight(owner.clone());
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
        self.catalog.lock().await.invalidate();
        // Fence late usage_limits spawns before closing probe_tasks so every spawned
        // refresh is included in the bounded shutdown wait.
        let _usage_fence = self.usage_limits.lock().await;
        drop(_usage_fence);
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
            let config = &owner.commands[&runtime];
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
            let journal = journal::ProtocolSession::load(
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
            let history_delivery = history::HistoryDelivery::for_tools(&host_tools);
            let deferred_history = if matches!(runtime, ExternalRuntime::Acp(_)) {
                Some(runtime::DeferredHistory {
                    delivery: history_delivery,
                    inputs: inputs.clone(),
                    task_id: request.task_id,
                    material_root: material_root.clone(),
                })
            } else {
                history_delivery
                    .apply(
                        inputs.as_ref(),
                        request.task_id,
                        journal.last_delivered_run(),
                        &material_root,
                        &mut materials.message,
                    )
                    .await?;
                None
            };
            if cancellation.is_cancelled() || binding.observation_retired().is_cancelled() {
                return Err(PrelaunchError::Other(Error::ObservationRetired));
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
            );
            let bridge = owner
                .bridge(&request, host_tools, material_root.join("mcp"))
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
        let native_request = serde_json::json!({
            "kind":"execute", "runtime":request.settings.runtime, "cwd":cwd,
            "message":materials.message,
            "images":materials.images,
            "tools":bridge.definitions(),
        });
        let mut native_request = native_request.as_object().expect("worker request").clone();
        for (key, value) in [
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
        #[cfg(windows)]
        let is_antigravity = runtime == ExternalRuntime::Native(NativeRuntime::Antigravity);
        let result = runtime::execute(
            runtime,
            &owner,
            cwd,
            native_request.into(),
            &mut journal,
            output,
            bridge,
            &mut steering,
            deferred_history,
            isolated,
        )
        .await;
        #[cfg(windows)]
        if is_antigravity
            && matches!(result, Ok(Outcome::Completed { .. }))
            && !cancellation.is_cancelled()
            && !binding.observation_retired().is_cancelled()
        {
            owner.maybe_update_antigravity(cwd);
        }
        result
    }
}

enum DiscoverWork {
    Runtime(ExternalRuntime),
    UsageLimits(ExternalRuntime),
}

const USAGE_LIMITS_TTL: Duration = Duration::from_secs(30);
const USAGE_LIMITS_MAX_ENTRIES: usize = 16;
const PROBE_FINISH_TIMEOUT: Duration = Duration::from_secs(5);

type UsageOutcome = Option<Result<Value, Error>>;

#[derive(Default)]
struct UsageLimitsCache {
    entries: BTreeMap<(String, ExternalRuntime), UsageEntry>,
}

struct UsageEntry {
    fingerprint: Option<probe_cache::ProbeFingerprint>,
    value: Option<Value>,
    checked: Option<Instant>,
    last_failed: Option<Instant>,
    in_flight: Option<tokio::sync::watch::Receiver<UsageOutcome>>,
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
        entry.value.is_none() && entry.checked.is_none() && entry.in_flight.is_none()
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
        if let Some(entry) = self.entries.get_mut(&key) {
            let fingerprint_changed = match (&entry.fingerprint, &fingerprint) {
                (Some(existing), Some(current)) => existing != current,
                (Some(_), None) => true,
                (None, Some(_)) => {
                    entry.value.is_some() || entry.checked.is_some() || entry.in_flight.is_some()
                }
                (None, None) => false,
            };
            if fingerprint_changed {
                entry.fingerprint = fingerprint.clone();
                entry.value = None;
                entry.checked = None;
                entry.last_failed = None;
                entry.in_flight = None;
            }
        }
        if !force_refresh && let Some(stale) = persisted_stale {
            let entry = self
                .entries
                .entry(key.clone())
                .or_insert_with(|| UsageEntry {
                    fingerprint: fingerprint.clone(),
                    value: None,
                    checked: None,
                    last_failed: None,
                    in_flight: None,
                });
            if entry.value.is_none() && entry.checked.is_none() && entry.in_flight.is_none() {
                entry.fingerprint = fingerprint.clone();
                entry.value = Some(stale);
            }
        }

        if force_refresh {
            if let Some(entry) = self.entries.get(&key)
                && let Some(rx) = &entry.in_flight
            {
                return UsagePlan::Wait(rx.clone());
            }
            self.evict_if_full(now);
            let (tx, rx) = tokio::sync::watch::channel(None);
            let entry = self.entries.entry(key).or_insert_with(|| UsageEntry {
                fingerprint: fingerprint.clone(),
                value: None,
                checked: None,
                last_failed: None,
                in_flight: None,
            });
            entry.in_flight = Some(rx.clone());
            return UsagePlan::FetchAndWait { tx, rx };
        }

        if let Some(entry) = self.entries.get_mut(&key) {
            let is_fresh = entry
                .checked
                .is_some_and(|checked| now.saturating_duration_since(checked) < USAGE_LIMITS_TTL);
            let in_failure_cooldown = entry
                .last_failed
                .is_some_and(|failed| now.saturating_duration_since(failed) < USAGE_LIMITS_TTL);
            if let Some(value) = entry.value.clone() {
                if is_fresh || in_failure_cooldown {
                    return UsagePlan::Immediate(value);
                }
                if let Some(rx) = &entry.in_flight {
                    return UsagePlan::Wait(rx.clone());
                }
                if entry.checked.is_none() {
                    let (tx, rx) = tokio::sync::watch::channel(None);
                    entry.in_flight = Some(rx);
                    return UsagePlan::StaleAndRefresh { value, tx };
                }
                let (tx, rx) = tokio::sync::watch::channel(None);
                entry.in_flight = Some(rx.clone());
                return UsagePlan::FetchAndWait { tx, rx };
            }
            if let Some(rx) = &entry.in_flight {
                return UsagePlan::Wait(rx.clone());
            }
        }

        self.evict_if_full(now);
        let (tx, rx) = tokio::sync::watch::channel(None);
        let entry = self.entries.entry(key).or_insert_with(|| UsageEntry {
            fingerprint,
            value: None,
            checked: None,
            last_failed: None,
            in_flight: None,
        });
        entry.in_flight = Some(rx.clone());
        UsagePlan::FetchAndWait { tx, rx }
    }

    fn evict_if_full(&mut self, now: Instant) {
        if self.entries.len() >= USAGE_LIMITS_MAX_ENTRIES {
            self.entries.retain(|_, entry| {
                entry.in_flight.is_some()
                    || entry.checked.is_some_and(|checked| {
                        now.saturating_duration_since(checked) < USAGE_LIMITS_TTL
                    })
            });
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
        let is_current = self.entries.get(&key).is_some_and(|entry| {
            entry
                .in_flight
                .as_ref()
                .is_some_and(|rx| rx.same_channel(&tx.subscribe()))
        });
        if is_current {
            if let Ok(value) = &result
                && value.get("kind").and_then(Value::as_str) == Some("ready")
            {
                if let Some(entry) = self.entries.get_mut(&key) {
                    entry.in_flight = None;
                    entry.fingerprint = fingerprint;
                    entry.value = Some(value.clone());
                    entry.checked = Some(now);
                    entry.last_failed = None;
                }
            } else if let Some(entry) = self.entries.get_mut(&key) {
                entry.in_flight = None;
                if entry.value.is_some() {
                    entry.last_failed = Some(now);
                } else {
                    self.entries.remove(&key);
                }
            }
        }
        let _ = tx.send(Some(result));
    }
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
            let runtime = ExternalRuntime::Native(NativeRuntime::Antigravity);
            let mut commands = BTreeMap::new();
            let mut names = BTreeMap::new();
            commands.insert(
                runtime.clone(),
                NativeCommand {
                    executable: self.binary.to_string_lossy().into_owned(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                },
            );
            names.insert(runtime, "Antigravity".into());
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
                commands,
                names,
                active_acp_protocols: std::sync::RwLock::new(BTreeMap::new()),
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
                #[cfg(windows)]
                agy_update: std::sync::Mutex::new(AgyUpdateState::default()),
                stop: CancellationToken::new(),
                endpoints: tokio::sync::Mutex::new(BTreeMap::new()),
                root: self.store.clone(),
                sessions,
                package: "test".into(),
                activation: "1".into(),
                basis: "test-basis".into(),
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
    async fn cold_restart_serves_stale_under_50ms_and_singleflights_background_refresh() {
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
        let (values, _, _) = ext1
            .catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Resolve,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(values[0]["models"]["models"][0]["id"], "model-v1");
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
                    () = tokio::time::sleep(Duration::from_millis(250)) => {}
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
        let (c1, c2, c3) = tokio::join!(
            ext2.catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Refresh,
                CancellationToken::new(),
            ),
            ext2.catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Refresh,
                CancellationToken::new(),
            ),
            ext2.catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Refresh,
                CancellationToken::new(),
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
            "cold SWR hit took {elapsed:?}, expected <50ms"
        );
        for res in [c1, c2, c3] {
            let (vals, refreshing, _) = res.unwrap();
            assert!(refreshing);
            assert_eq!(vals[0]["models"]["models"][0]["id"], "model-v1");
        }
        assert_eq!(u1["limits"][0]["usedPercent"], 10.0);

        let (u2, u3) = tokio::join!(
            ext2.usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                false,
                CancellationToken::new(),
            ),
            ext2.usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                false,
                CancellationToken::new(),
            ),
        );
        assert_eq!(u2.unwrap()["limits"][0]["usedPercent"], 42.0);
        assert_eq!(u3.unwrap()["limits"][0]["usedPercent"], 42.0);

        tokio::time::timeout(Duration::from_secs(2), changes.changed())
            .await
            .expect("catalog_changes notification")
            .unwrap();
        let (resolved_catalog, refreshing, _) = ext2
            .catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Resolve,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!refreshing);
        assert_eq!(resolved_catalog[0]["models"]["models"][0]["id"], "model-v2");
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
        let usage3 = ext3
            .usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                false,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(usage3["limits"][0]["usedPercent"], 42.0);
        ext3.finish().await.unwrap();
    }

    #[tokio::test]
    async fn binary_mtime_change_and_corrupt_json_fall_back_to_live_probe() {
        let env = TestEnv::new().await;
        let runtime = ExternalRuntime::Native(NativeRuntime::Antigravity);

        let ext1 = env.external(Arc::new(|_, work, _| {
            Box::pin(async move {
                match work {
                    DiscoverWork::Runtime(_) => Ok(catalog_value("old-model")),
                    DiscoverWork::UsageLimits(_) => Ok(usage_value(15.0)),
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
        let cache_file = ext1.probe_cache.file_path();
        ext1.finish().await.unwrap();

        std::fs::write(&env.binary, b"#!/bin/sh\necho upgraded-binary-v2\n").unwrap();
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
        assert!(
            vals.is_empty(),
            "stale cache must not match upgraded binary"
        );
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
        let (resolved, _, _) = ext2
            .catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Resolve,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(resolved[0]["models"]["models"][0]["id"], "new-model");
        ext2.finish().await.unwrap();

        std::fs::write(&cache_file, b"{{not valid json").unwrap();
        let ext3 = env.external(Arc::new(|_, work, _| {
            Box::pin(async move {
                match work {
                    DiscoverWork::Runtime(_) => Ok(catalog_value("repaired-model")),
                    DiscoverWork::UsageLimits(_) => Ok(usage_value(66.0)),
                }
            })
        }));
        let usage = ext3
            .usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                false,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(usage["limits"][0]["usedPercent"], 66.0);
        let (resolved, _, _) = ext3
            .catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Resolve,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(resolved[0]["models"]["models"][0]["id"], "repaired-model");
        ext3.finish().await.unwrap();
    }

    #[tokio::test]
    async fn force_refresh_bypasses_stale_and_updates_disk_cache() {
        let env = TestEnv::new().await;
        let runtime = ExternalRuntime::Native(NativeRuntime::Antigravity);

        let ext1 = env.external(Arc::new(|_, work, _| {
            Box::pin(async move {
                match work {
                    DiscoverWork::Runtime(_) => Ok(catalog_value("stale-model")),
                    DiscoverWork::UsageLimits(_) => Ok(usage_value(20.0)),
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

        let ext2 = env.external(Arc::new(|_, work, _| {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(30)).await;
                match work {
                    DiscoverWork::Runtime(_) => Ok(catalog_value("forced-model")),
                    DiscoverWork::UsageLimits(_) => Ok(usage_value(88.0)),
                }
            })
        }));
        let usage = ext2
            .usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                true,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(usage["limits"][0]["usedPercent"], 88.0);

        let status = ext2
            .status(
                env.cwd.clone(),
                Some(runtime.clone()),
                true,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(status[0]["models"]["kind"], "ready");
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
        assert_eq!(vals[0]["models"]["models"][0]["id"], "forced-model");
        let usage3 = ext3
            .usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                false,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(usage3["limits"][0]["usedPercent"], 88.0);
        ext3.finish().await.unwrap();
    }

    #[tokio::test]
    async fn probe_failure_never_overwrites_valid_disk_snapshot() {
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

        let ext2 = env.external(Arc::new(|_, work, _| {
            Box::pin(async move {
                match work {
                    DiscoverWork::Runtime(_) => Ok(serde_json::json!({
                        "runtime": "antigravity",
                        "installation": {"kind": "available"},
                        "authentication": {"kind": "unknown"},
                        "models": {"kind": "error", "detail": "network timeout"}
                    })),
                    DiscoverWork::UsageLimits(_) => Err(Error::Provider("probe failed".into())),
                }
            })
        }));
        let _ = ext2
            .catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Resolve,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let forced_err = ext2
            .usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                true,
                CancellationToken::new(),
            )
            .await;
        assert!(forced_err.is_err());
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
            .usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                false,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(usage["limits"][0]["usedPercent"], 33.0);
        ext3.finish().await.unwrap();
    }

    #[tokio::test]
    async fn finish_cancels_in_flight_background_swr_refresh_promptly() {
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

        let ext2 = env.external(Arc::new(|_, _, cancel| {
            Box::pin(async move {
                tokio::select! {
                    () = cancel.cancelled() => Err(Error::Cancelled),
                    () = tokio::time::sleep(Duration::from_secs(10)) => Ok(usage_value(99.0)),
                }
            })
        }));
        let _ = ext2
            .catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Refresh,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let _ = ext2
            .usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                false,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        let close_started = Instant::now();
        tokio::time::timeout(Duration::from_secs(1), ext2.finish())
            .await
            .expect("finish must cancel background SWR tasks promptly")
            .unwrap();
        assert!(
            close_started.elapsed() < Duration::from_millis(500),
            "finish took {:?}",
            close_started.elapsed()
        );
    }

    #[test]
    fn usage_limits_cache_steady_state_expiry_fetches_live_without_double_ttl() {
        let mut cache = UsageLimitsCache::default();
        let runtime = ExternalRuntime::Native(NativeRuntime::Antigravity);
        let t0 = Instant::now();

        let plan1 = cache.prepare(
            "cwd",
            runtime.clone(),
            None,
            Some(usage_value(10.0)),
            false,
            t0,
        );
        let tx1 = match plan1 {
            UsagePlan::StaleAndRefresh { value, tx } => {
                assert_eq!(value["limits"][0]["usedPercent"], 10.0);
                tx
            }
            _ => panic!("expected StaleAndRefresh on cold disk stale"),
        };

        assert!(matches!(
            cache.prepare("cwd", runtime.clone(), None, None, false, t0),
            UsagePlan::Wait(_)
        ));

        cache.complete("cwd", runtime.clone(), None, tx1, Ok(usage_value(20.0)), t0);

        assert!(matches!(
            cache.prepare(
                "cwd",
                runtime.clone(),
                None,
                None,
                false,
                t0 + Duration::from_secs(5),
            ),
            UsagePlan::Immediate(val) if val["limits"][0]["usedPercent"] == 20.0
        ));

        let expired = t0 + USAGE_LIMITS_TTL + Duration::from_secs(1);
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
    async fn mid_probe_binary_upgrade_discards_stale_probe_and_uninstall_invalidates_memory() {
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
                        let n = cn.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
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

        let _ = ext
            .catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Refresh,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        v1_started.notified().await;

        std::fs::write(&env.binary, b"#!/bin/sh\necho upgraded-v2\n").unwrap();

        let (resolved, refreshing, _) = ext
            .catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Resolve,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!refreshing);
        assert_eq!(resolved[0]["models"]["models"][0]["id"], "fresh-v2");

        v1_release.notify_one();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let (after_stale, _, _) = ext
            .catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Snapshot,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(after_stale[0]["models"]["models"][0]["id"], "fresh-v2");

        let usage_warm = ext
            .usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                false,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(usage_warm["limits"][0]["usedPercent"], 50.0);

        std::fs::remove_file(&env.binary).unwrap();
        let (after_uninstall, refreshing, _) = ext
            .catalog(
                env.cwd.clone(),
                Some(runtime.clone()),
                catalog::Read::Refresh,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(refreshing);
        assert!(after_uninstall.is_empty());

        ext.finish().await.unwrap();
    }

    #[tokio::test]
    async fn finish_returns_bounded_error_when_probe_ignores_cancel() {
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

        let probe_started = Arc::new(tokio::sync::Notify::new());
        let ps = probe_started.clone();
        let ext2 = env.external(Arc::new(move |_, _, _| {
            let ps = ps.clone();
            Box::pin(async move {
                ps.notify_one();
                std::future::pending::<Result<Value, Error>>().await
            })
        }));
        let stale = ext2
            .usage_limits(
                env.cwd.clone(),
                runtime.clone(),
                false,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(stale["limits"][0]["usedPercent"], 25.0);
        probe_started.notified().await;

        let started = Instant::now();
        let result = tokio::time::timeout(Duration::from_secs(8), ext2.finish())
            .await
            .expect("finish must stay bounded instead of hanging forever");
        assert!(
            result.is_err(),
            "wedged probe must report an unconfirmed cleanup error"
        );
        assert!(
            started.elapsed() < Duration::from_secs(7),
            "queries and probe_tasks must share one 5s budget, took {:?}",
            started.elapsed()
        );
    }
}
