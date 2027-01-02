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

use crate::{
    Configuration, IMPLEMENTATION, NativeContext, configuration_schema, contract::*, workspace,
};
use futures_util::future::BoxFuture;

#[inline(never)]
pub(crate) fn box_future<'a, T, F>(make: impl FnOnce() -> F) -> BoxFuture<'a, T>
where
    F: std::future::Future<Output = T> + std::marker::Send + 'a,
{
    Box::pin(make())
}
use maka_agent_engine::{Engine, RunError};

pub(crate) mod access;
mod assistant;
mod attachments;
mod auxiliary;
mod checkpoints;
pub(crate) mod compaction;
mod completions;
mod context;
mod continuation;
mod creation;
mod cross_root;
mod decisions;
mod discovery;
mod execution;
mod submission;
pub(crate) use access::RunAccess;
mod capture;
mod capture_budget;
mod catalog;
mod driver_assembly;
mod driver_cells;
mod driver_executor;
mod driver_executor_inputs;
mod driver_executor_publication;
mod driver_external_effects;
mod external_recovery;
pub(crate) mod joined_rooms;
pub mod realtime;
pub(crate) mod room_avatar;
mod rooms;
mod send;
pub(crate) mod session_tools;
use send::NativeMutation;
mod baka;
mod channels;
mod cleanup_driver;
mod cleanup_source;
mod driver;
mod driver_cleanup;
pub(crate) mod driver_model;
mod external_setup;
mod files;
mod fork;
mod git;
mod github;
mod global_instructions;
mod goal;
mod image_generation;
mod imports;
mod initialization;
mod interactions;
mod lifecycle;
mod mcp;
mod memory;
mod models;
mod notifications;
mod patches;
mod predictions;
mod preferences;
mod remote_image;
mod roles;
mod video_view;
pub use roles::role_model_availability;
pub(crate) mod dictation_polish;
mod projects;
mod queue;
pub(crate) mod quick_tools_tools;
mod recall;
mod runs;
mod runtime_snapshot;
pub(crate) mod sample;
mod scheduler;
mod session_groups;
#[cfg(test)]
pub(crate) mod settings_test_support;
pub(crate) mod settings_tools;
pub(crate) mod setup;
mod skills;
mod steering;
mod symbols;
mod system_permission;
mod system_prompt;
mod title;
mod todo;
pub(crate) mod tool_providers;
mod work;
pub(crate) mod worker_progress;
mod workspace_change;
mod worktrees;
use maka_agent_facts::composition::SourceKind;
use maka_agent_facts::composition::SourceRevision;
use maka_agent_facts::configuration::policy::RuntimePolicySnapshot;
use maka_agent_facts::durable::{BackendSpec, ExecutionIdentity, RunSpec};
use maka_agent_facts::execution::*;
use maka_agent_facts::input::DeliveredMessage;
use maka_agent_facts::input::MessageInput;
use maka_agent_facts::language::{Language, LanguagePreference};
use maka_agent_facts::message::*;
use maka_config::ConfigurationStore;
use maka_event_log::{RootStore, sessions::SessionRecord};
use maka_model::ModelExecutor;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Mutex;
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use uuid::Uuid;

use maka_agent_api::session::{ResolvedConfiguration, StoredSessionConfiguration};

pub(crate) fn resolve_session(
    session: SessionRecord<StoredSessionConfiguration>,
) -> Result<SessionRecord<ResolvedConfiguration>, String> {
    maka_agent_authority::permissions::resolve_session(session)
        .map_err(|_| "agent_workspace_binding_unavailable".into())
}

/// Live preparation captured by this activation; durable inputs are frozen into RunSpec separately.
#[derive(Clone)]
struct CapturedRun {
    mcp_catalog: Option<Arc<crate::mcp::Catalog>>,
    mcp_revision: Option<String>,
    client_mcp: Option<crate::mcp::ClientGeneration>,
    compaction_prompt: Option<String>,
    collaboration_mode: CollaborationMode,
    background_kind: BackgroundKind,
    tool_discovery: bool,
    allowed_tools: Option<Vec<String>>,
    background: Option<ScheduledTarget>,
    background_sandbox_ceiling: Option<maka_sandbox::Sandbox>,
    internal_bindings: Arc<BTreeMap<String, Option<String>>>,
    automatic_memory_epoch: Option<u64>,
    memory_admission: maka_agent_facts::memory::MemoryAdmission,
    memory: Option<Arc<maka_agent_facts::memory::MemoryProjection>>,
    behavior: Option<SystemPrompt>,
    model: Option<crate::model::AcceptedModel>,
    executor: Option<crate::executor::Accepted>,
    workspace: Workspace,
    binding: maka_sandbox::workspace::BindingStamp,
    fingerprint: String,
    language: Language,
}
#[derive(Clone, Default, PartialEq, Eq)]
enum BackgroundKind {
    #[default]
    Interactive,
    Schedule {
        task_id: String,
    },
    Goal(Uuid),
}
#[derive(Clone)]
struct Control {
    compacting: bool,
    preview:
        tokio::sync::watch::Receiver<Option<Arc<maka_agent_facts::model::assembly::AttemptCut>>>,
    execution: ExecutionIdentity,
    access: std::sync::Weak<access::RunAccess>,
    basis: Arc<CapturedRun>,
    cancellation: CancellationToken,
}
#[derive(Clone)]
struct PreparingRun {
    run: maka_agent_facts::durable::RunId,
    client_mcp: Option<crate::mcp::ClientGeneration>,
    cancellation: CancellationToken,
    completion: futures_util::future::Shared<
        BoxFuture<'static, maka_plugin_core::operation::OperationCleanup>,
    >,
}
struct FinishingRun {
    run: maka_agent_facts::durable::RunId,
    client_mcp: Option<crate::mcp::ClientGeneration>,
    settlement: Option<maka_event_log::root_store::WorkSettlementObserver>,
}
#[derive(Default)]
struct Runs {
    closing: bool,
    controls: BTreeMap<String, Control>,
    preparing: BTreeMap<String, PreparingRun>,
    finishing: BTreeMap<String, FinishingRun>,
    /// A failed probe only becomes runnable again after its Run gains evidence.
    failed_frontiers: BTreeMap<String, (maka_agent_facts::durable::RunId, u64)>,
    /// Original execution custody retained after its worker has ended.
    retained_cleanup: BTreeMap<String, Vec<Arc<driver_cleanup::RetainedScope>>>,
    /// Original cleanup publications whose commit outcome is still unresolved.
    pending_cleanup: BTreeMap<String, cleanup_driver::PendingCleanup>,
}
impl Runs {
    fn busy(&self, session: &str) -> bool {
        self.controls.contains_key(session)
            || self.preparing.contains_key(session)
            || self.finishing.contains_key(session)
            || self.retained_cleanup.contains_key(session)
            || self.pending_cleanup.contains_key(session)
    }
}
struct AgentCaller {
    host_capabilities: HostCapabilities,
    session_id: String,
    incognito: bool,
    permissions: WorkspacePermissions,
    tools: Option<Vec<String>>,
    fence: maka_agent_state::CallerFence,
}

fn cap_permissions(
    base: WorkspacePermissions,
    ceiling: &WorkspacePermissions,
) -> WorkspacePermissions {
    let access = match (base.access, ceiling.access) {
        (WorkspaceAccess::ReadOnly, _) | (_, WorkspaceAccess::ReadOnly) => {
            WorkspaceAccess::ReadOnly
        }
        (WorkspaceAccess::WorkspaceWrite, _) | (_, WorkspaceAccess::WorkspaceWrite) => {
            WorkspaceAccess::WorkspaceWrite
        }
        (WorkspaceAccess::DangerFullAccess, WorkspaceAccess::DangerFullAccess) => {
            WorkspaceAccess::DangerFullAccess
        }
    };
    WorkspacePermissions {
        access,
        request_permissions: base.request_permissions && ceiling.request_permissions,
    }
}

pub(super) fn intersect_tools(
    requested: Option<Vec<String>>,
    ceiling: Option<Vec<String>>,
) -> Option<Vec<String>> {
    match (requested, ceiling) {
        (Some(names), Some(ceiling)) => Some(
            names
                .into_iter()
                .filter(|name| ceiling.contains(name))
                .collect(),
        ),
        (requested, ceiling) => requested.or(ceiling),
    }
}

/// Why observing persisted admission state cannot proceed.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum AdmissionError {
    /// A later observation may see a state that this one cannot.
    Retry(String),
    /// Blocked until a Queue topic commit occurs (for example, restoring an
    /// archived session commits with `CommitTopic::Queue`).
    BlockedUntilQueueChange(String),
    Permanent(String),
}
impl From<String> for AdmissionError {
    fn from(message: String) -> Self {
        Self::Retry(message)
    }
}
impl From<&str> for AdmissionError {
    fn from(message: &str) -> Self {
        Self::Retry(message.into())
    }
}
impl From<AdmissionError> for String {
    fn from(error: AdmissionError) -> Self {
        match error {
            AdmissionError::Retry(message)
            | AdmissionError::BlockedUntilQueueChange(message)
            | AdmissionError::Permanent(message) => message,
        }
    }
}
impl std::fmt::Display for AdmissionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::Retry(message)
            | Self::BlockedUntilQueueChange(message)
            | Self::Permanent(message) => message,
        };
        formatter.write_str(message)
    }
}

pub(crate) struct Owner {
    model_reader_process: maka_process::lifetime::ProcessIdentity,
    pub store: Arc<RootStore>,
    network: Option<Arc<dyn joined_rooms::RoomNetwork>>,
    root_router: Option<Arc<dyn maka_host_runtime::application::RootRouter>>,
    pub(crate) remote_inference: Arc<crate::remote_inference::RemoteInference>,
    pub(crate) helper: std::path::PathBuf,
    pricing: Option<Arc<dyn maka_agent_engine::pricing::Pricing>>,
    activation_budget: Option<maka_agent_facts::durable::Budget>,
    initial_permissions: Option<WorkspacePermissions>,
    private_path_protection: maka_sandbox::Sandbox,
    pub(super) durable: maka_agent_state::Store,
    pub(super) services: maka_host_runtime::application::NativeServices,
    wake_notify: tokio::sync::Notify,
    #[cfg(test)]
    baka_wake_stop: CancellationToken,
    #[cfg(test)]
    baka_wake_stopped: tokio::sync::watch::Sender<bool>,
    physical_changes: tokio::sync::watch::Sender<()>,
    pub(crate) star_changes: tokio::sync::broadcast::Sender<String>,
    pub(crate) progress: worker_progress::Registry,
    builtin_server: maka_host_runtime::application::host::remote_access::BuiltinServerReader,
    host_management: maka_host_runtime::application::host::remote_access::HostManagementReader,
    trusted_message_authorities: Arc<std::sync::Mutex<settings_tools::TrustedMessageAuthorities>>,
    pub(crate) quick_tools: Arc<quick_tools_tools::QuickToolsRegistry>,
    pub recall: Arc<recall::Recall>,
    scheduler: Arc<scheduler::Scheduler>,
    todo: Arc<todo::Todo>,
    baka: Arc<baka::Baka>,
    goals: Arc<goal::Goals>,
    prompt_handoffs: Arc<driver_model::PromptHandoffs>,
    auxiliary: auxiliary::Auxiliary,
    titles: title::Registry,
    pub settings: Configuration,
    pub prefix: String,
    pub data_source: DataSource,
    pub(crate) configuration: Arc<ConfigurationStore>,
    pub(crate) catalog: Arc<maka_providers::catalog::Catalog>,
    credentials: crate::model::Credentials,
    revision: SourceRevision,
    configured_locale: LanguagePreference,
    native_language: Language,
    instruction_home: Option<Arc<cap_std::fs::Dir>>,
    instruction_root: Option<Arc<assistant::InstructionRoot>>,
    roles_tx: tokio::sync::watch::Sender<u64>,
    role_write_lock: tokio::sync::Mutex<()>,
    legacy_presets_migrated: tokio::sync::OnceCell<()>,
    pub import_roots: Vec<workspace::Root>,
    import_summaries: Arc<maka_session_import::catalog::SummaryCache>,
    pub(crate) managed_worktrees: std::path::PathBuf,
    /// The user's home directory, which a leading `~` in a caller's path
    /// stands for.
    pub home: Option<std::path::PathBuf>,
    code_executor: maka_tools::CodeExecutor,
    tools: crate::tools::Declarations,
    tool_catalog: crate::tools::PreparedCatalog,
    selection_cache: std::sync::Mutex<
        Vec<(
            maka_agent_facts::durable::ContentRef,
            Arc<crate::tools::SelectionSnapshot>,
        )>,
    >,
    image_generation_cache: std::sync::Mutex<Option<image_generation::CandidateCache>>,
    pub(crate) room_avatar_cache: room_avatar::AvatarCache,
    pub(crate) room_spaces: Arc<crate::room_space::RoomSpaceHub>,
    codex_video_cache: Arc<video_view::CodexVideoUploadCache>,
    mcp: crate::mcp::Servers,
    mcp_projects: Arc<crate::mcp::Projects>,
    tool_providers: Arc<tool_providers::Registry>,
    tool_basis: Arc<Vec<crate::tools::SelectedTool>>,
    editing_tools: Vec<(String, maka_agent_facts::execution::EditingTools)>,
    skills: Option<skills::Library>,
    decisions: Option<decisions::Client>,
    pub(super) executors: crate::executor::Executors,
    runs: Arc<runs::Registry>,
    workers: TaskTracker,
    cleanup_workers: TaskTracker,
    producers: TaskTracker,
    retirements_in_flight: lifecycle::RetirementSlots,
    lsp_pool: maka_fs_tools::symbols::LspPool,
    github: github::GitHubHub,
    producer_gate: Arc<Mutex<()>>,
    recoverable_close: std::sync::atomic::AtomicBool,
    stop: CancellationToken,
    pub(crate) retiring: CancellationToken,
    acp_probe: crate::executor::external::AcpProbeSlot,
    acp_probe_next: std::sync::atomic::AtomicU64,
    acp_connection_test: Arc<Mutex<Option<(u64, CancellationToken)>>>,
    acp_connection_test_next: std::sync::atomic::AtomicU64,
}
impl Owner {
    pub(super) fn execution_contains_session(&self, session: &str) -> bool {
        self.store
            .checkpoint_execution()
            .is_none_or(|execution| execution.grant().binding.source.session == session)
    }

    pub(super) async fn require_execution_spec(
        &self,
        spec: &RunSpec,
    ) -> Result<(), AdmissionError> {
        self.require_execution(&spec.session_id).await?;
        if let Some(execution) = self.store.checkpoint_execution() {
            if !matches!(spec.backend, BackendSpec::Model { .. }) {
                return Err(AdmissionError::Permanent(
                    "execution_grant_requires_native_model_backend".into(),
                ));
            }
            if !execution
                .grant()
                .permissions
                .sandbox
                .contains(&spec.approval_ceiling())
                .map_err(|error| error.to_string())?
            {
                return Err(AdmissionError::Permanent(
                    "restored_run_exceeds_execution_grant".into(),
                ));
            }
        }
        Ok(())
    }

    pub(super) async fn require_execution(&self, session: &str) -> Result<(), String> {
        if let Some(execution) = self.store.checkpoint_execution() {
            execution
                .check_session(session)
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn isolated_runtime(
        &self,
        _state_root: &std::path::Path,
    ) -> maka_process::isolated::SandboxRuntime {
        let runtime = maka_process::isolated::SandboxRuntime::default();
        #[cfg(target_os = "linux")]
        let runtime = runtime.with_network_helper(self.helper.clone());
        #[cfg(windows)]
        let runtime = runtime.with_backend(Arc::new(
            maka_host_runtime::sandbox::windows::Backend::new(_state_root, &self.helper),
        ));
        runtime
    }

    pub(crate) fn preview_epoch(&self) -> &str {
        &self.revision.activation
    }

    pub(crate) async fn preview_reader(
        &self,
        session: &str,
    ) -> Option<
        tokio::sync::watch::Receiver<Option<Arc<maka_agent_facts::model::assembly::AttemptCut>>>,
    > {
        self.runs
            .lock()
            .await
            .controls
            .get(session)
            .map(|control| control.preview.clone())
    }

    pub(crate) fn tool_store(
        &self,
        context: &maka_agent_facts::tools::ToolCallContext,
    ) -> Result<maka_event_log::SessionStore, String> {
        let custody = context
            .custody
            .as_deref()
            .ok_or("agent_work_custody_unavailable")?;
        self.store
            .session_for_work(custody, &context.execution.session_id)
            .map_err(|error| error.to_string())
    }
    pub(crate) fn resolve_language(&self, snapshot: &RuntimePolicySnapshot) -> Language {
        snapshot
            .policy
            .language
            .as_ref()
            .unwrap_or(&self.configured_locale)
            .resolve(self.native_language)
    }

    pub(crate) async fn executor_setup(
        self: &Arc<Self>,
        input: maka_agent_api::executor::setup::Input,
        context: maka_host_runtime::application::Context,
    ) -> Result<maka_host_runtime::application::HandlerValue, String> {
        let context = Arc::new(context);
        let binding = self.executors.setup_binding(&input.executor)?;
        let purpose = match &input.action {
            maka_agent_api::executor::setup::Action::Check => setup::SetupPurpose::Check,
            maka_agent_api::executor::setup::Action::Authenticate { .. } => {
                setup::SetupPurpose::Authenticate
            }
        };
        let source = self.setup_source(context.clone(), binding, purpose)?;
        self.executors.setup(input, &context, source).await
    }

    pub async fn open(
        context: NativeContext,
        input: Value,
        catalog: Arc<maka_providers::catalog::Catalog>,
        durable: maka_agent_state::Store,
        helper: std::path::PathBuf,
        resources: crate::Resources,
    ) -> Result<Arc<Self>, initialization::InitializationError> {
        let model_reader_process =
            tokio::task::spawn_blocking(maka_process::lifetime::ProcessIdentity::current)
                .await
                .map_err(|_| "agent_model_process_capture_worker_failed")?
                .map_err(|_| "agent_model_process_capture_failed")?;
        let mut additional = vec![compaction::tool()];
        let mut internal_bindings = BTreeMap::new();
        if !jsonschema_valid(&input) {
            return Err("agent_configuration_invalid".into());
        }
        let mut settings: Configuration =
            serde_json::from_value(input).map_err(|_| "agent_configuration_invalid")?;
        let persistence = context.persistence().ok_or("agent_requires_persistence")?;
        durable
            .validate_root(
                &persistence
                    .store()
                    .data_writer()
                    .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        durable
            .capture_host_start()
            .await
            .map_err(|e| e.to_string())?;
        let root = persistence
            .store()
            .owned_root()
            .map_err(|_| "agent_root_unavailable")?;
        let data_source = DataSource {
            state_domain: persistence.source().state_domain.clone(),
            deployment: persistence.source().deployment,
            namespace: context.activation().instance().clone(),
        };
        let execution = persistence.store().checkpoint_execution();
        if let Some(execution) = execution {
            let source = &execution.grant().binding.source;
            if source.scope.state_domain != data_source.state_domain
                || source.scope.deployment != data_source.deployment
                || source.scope.namespace != data_source.namespace
            {
                return Err("agent_execution_scope_mismatch".into());
            }
            execution.check().await.map_err(|e| e.to_string())?;
            // Managed execution owns one ordinary Session, not Root-wide producers or tools.
            settings.goals = false;
            settings.scheduled_tasks = false;
            settings.baka = false;
        }
        let prefix = maka_agent_authority::session_namespace(
            &persistence.source().state_domain,
            persistence.source().deployment,
            context.activation().instance(),
        );
        let managed_worktrees = root.canonical_path().join("subagent-worktrees");
        let import_specs = settings.import_roots.clone();
        let root_path = root.canonical_path().to_owned();
        let import_roots =
            tokio::task::spawn_blocking(move || workspace::open(import_specs, &root_path))
                .await
                .map_err(|_| "agent_workspace_configuration_worker_failed")??;
        let home = std::env::home_dir();
        let workers = TaskTracker::new();
        let stop = execution
            .map(|execution| execution.cancellation().child_token())
            .unwrap_or_default();
        let revision = SourceRevision {
            kind: SourceKind::ModelProvider,
            name: IMPLEMENTATION.into(),
            package_id: context.package().id.clone(),
            entry_id: IMPLEMENTATION.into(),
            activation: context.activation().epoch().to_string(),
            revision: context.package().revision.clone(),
        };
        // Match Codex's five-minute stream idle allowance for slow model steps.
        let mut models = ModelExecutor::for_source(Duration::from_secs(300), revision.clone())
            .map_err(|_| "agent_executor_unavailable")?;
        let inference_router = crate::remote_inference::InferenceRouter::combine(
            context.root_router(),
            resources.model_share_router,
        );
        if let Some(router) = inference_router.clone() {
            models = models.with_remote_dispatcher(
                crate::remote_inference::model::RemoteModelClient::new(router),
            );
        }
        let run_owner = maka_agent_facts::durable::RunOwner {
            deployment: data_source.deployment,
            namespace: data_source.namespace.clone(),
        };
        let auxiliary = auxiliary::Auxiliary::new(models.clone(), run_owner.clone());
        let code_executor = maka_tools::CodeExecutor::new(maka_code_runtime::CellLimits::default())
            .and_then(|executor| {
                executor.with_python_worker(helper.with_file_name(if cfg!(windows) {
                    "maka-python-worker.exe"
                } else {
                    "maka-python-worker"
                }))
            })
            .map_err(|_| "agent_executor_unavailable")?;
        let configured_locale = LanguagePreference::from_locale(&settings.locale);
        let native_language = maka_agent_facts::language::Language::system();
        let skills = skills::Library::select(&context, &settings, revision.clone())?;
        let decisions = decisions::Client::select(&context)?;
        let assistant = settings.assistant.clone();
        let instructions = resources.instruction_root.map(|grant| {
            let mut paths = resources.private_paths.clone();
            paths.push(root.canonical_path().to_owned());
            paths.push(root.control_directory().to_owned());
            if let Some(config) = &resources.configuration_root {
                paths.push(config.canonical_path().to_owned());
                paths.push(config.control_directory().to_owned());
            }
            (grant, paths)
        });
        let (instruction_home, instruction_root) = tokio::task::spawn_blocking(move || {
            let home = assistant::open_home(assistant.as_ref())?;
            let root = instructions
                .map(|(grant, paths)| assistant::InstructionRoot::open(&grant, &paths))
                .transpose()?;
            Ok::<_, String>((home, root))
        })
        .await
        .map_err(|_| "agent_instructions_unavailable")??;
        let remote_inference =
            crate::remote_inference::RemoteInference::new(inference_router.clone());
        let executors = crate::executor::Executors::capture_with_router(
            &context,
            &root,
            &data_source,
            &settings.executors,
            settings.external.take(),
            inference_router.clone(),
        )?;
        let private_paths = resources.private_paths.into_iter().chain(
            resources
                .configuration_root
                .as_ref()
                .map(|root| root.canonical_path().to_owned()),
        );
        let private_path_protection = build_private_path_protection(private_paths)?;
        let configuration = Arc::new(
            ConfigurationStore::for_root(resources.configuration_root.unwrap_or(root))
                .await
                .map_err(|error| {
                    tracing::error!(stage = "configuration_store_open", cause = crate::diagnostics::config_cause(&error),
                        activation = %context.activation().epoch(), instance = ?context.activation().instance(),
                        "Agent configuration store failed to open");
                    "agent_configuration_unavailable"
                })?,
        );

        let recall = Arc::new(recall::Recall {
            authority: Default::default(),
            store: persistence.store().clone(),
            durable: durable.clone(),
            owner: run_owner,
            prefix: prefix.clone(),
            data_source: data_source.clone(),
            enabled: settings.recall,
            stop: stop.clone(),
            workers: workers.clone(),
            services: context.services(),
        });
        if settings.recall {
            additional.extend(recall.tools());
        }
        let scheduler = Arc::new(scheduler::Scheduler::new(
            persistence.store().clone(),
            prefix.clone(),
        ));
        if settings.scheduled_tasks {
            additional.extend(scheduler.tools());
        }
        let todo = Arc::new(todo::Todo::new(persistence.store().clone(), prefix.clone()));
        if settings.todo {
            additional.extend(todo.tools());
        }
        let goals = Arc::new(goal::Goals::new(
            persistence.store().clone(),
            prefix.clone(),
        ));
        if settings.goals {
            additional.extend(goals.tools());
        }
        let baka = Arc::new(baka::Baka::new(persistence.store().clone(), prefix.clone()));
        // Baka identity must be known before activation schedules queued work.
        if let Err(error) = baka.load().await {
            return Err(initialization::InitializationError::owned(
                format!("agent_baka_unavailable: {error}"),
                configuration,
                None,
                persistence.store().clone(),
            ));
        }
        if settings.baka {
            additional.extend(baka.tools());
        }
        let request_projected = [image_generation::declaration(), video_view::declaration()];
        additional.extend(mcp::tools::declarations());
        additional.extend(settings_tools::declarations());
        additional.extend(quick_tools_tools::declarations());
        let mut mcp = match crate::mcp::Servers::open(&settings.mcp_servers, &configuration).await {
            Ok(mcp) => mcp,
            Err(error) => {
                return Err(initialization::InitializationError::owned(
                    error.message,
                    configuration,
                    error.material,
                    persistence.store().clone(),
                ));
            }
        };
        let mcp_registrations = std::mem::take(&mut mcp.registrations);
        internal_bindings.append(&mut mcp.bindings);
        let internal_tools: Vec<_> = additional
            .iter()
            .chain(&request_projected)
            .chain(&mcp_registrations)
            .map(|tool| tool.definition.clone())
            .collect();
        let always_visible: Vec<_> = baka::TOOLS
            .into_iter()
            .chain([image_generation::NAME, video_view::NAME])
            .chain(discovery::VISIBLE_TOOLS.iter().copied())
            .collect();
        let services = context.services();
        let managed = execution.is_some();
        let prepared_tools = tokio::task::spawn_blocking(move || {
            let _ = managed;
            let mut catalog = crate::tools::catalog(
                services,
                &settings.tools,
                additional,
                request_projected,
                &always_visible,
            )?;
            catalog.tools = catalog
                .tools
                .with_additional(mcp_registrations)
                .map_err(|_| "agent_tool_catalog_invalid".to_owned())?;
            Ok((settings, catalog))
        })
        .await
        .unwrap_or_else(|error| Err(format!("agent tool catalog worker failed: {error}")));
        let (
            settings,
            crate::tools::Catalog {
                tools,
                prepared: tool_catalog,
                basis: tool_basis,
                editing: editing_tools,
            },
        ) = match prepared_tools {
            Ok(tools) => tools,
            Err(error) => {
                let mcp_cleanup = mcp.close().await;
                let (message, material) = match mcp_cleanup {
                    Ok(()) => (error, None),
                    Err(cleanup) => (
                        format!("{error}; MCP cleanup: {}", cleanup.message),
                        Some(cleanup.material),
                    ),
                };
                return Err(initialization::InitializationError::owned(
                    message,
                    configuration,
                    material,
                    persistence.store().clone(),
                ));
            }
        };
        let credentials = crate::model::Credentials {
            #[cfg(test)]
            observation: resources.model_observation,
            executor: models.clone(),
            router: inference_router,
            inventory: Arc::new(crate::model::codex_inventory::Authority::new(
                workers.clone(),
                stop.clone(),
            )),
            refresh: Arc::new(crate::model::oauth::Authority::new(
                workers.clone(),
                stop.clone(),
            )),
        };
        let producers = TaskTracker::new();
        let tool_providers = tool_providers::Registry::start(
            context.services().clone(),
            &tools,
            &producers,
            stop.child_token(),
        );
        let mcp_projects = Arc::new(crate::mcp::Projects::new(
            crate::mcp::Catalog {
                revision: None,
                client_mcp: None,
                plugin_overlay: false,
                live_bindings: mcp.live_bindings.clone(),
                live_servers: Arc::new(
                    mcp.server_connections()
                        .map(|(name, connection)| {
                            (
                                name.to_owned(),
                                crate::mcp::LiveServer::new(
                                    crate::mcp::McpLayerOrigin::Installation,
                                    connection.clone(),
                                ),
                            )
                        })
                        .collect(),
                ),
                _parent: None,
                _layer_owner: None,
                tools: tools.clone(),
                definitions: Arc::new(internal_tools),
                bindings: Arc::new(internal_bindings),
            },
            tool_providers.clone(),
            prefix.clone(),
            instruction_home.clone().zip(
                settings
                    .assistant
                    .as_ref()
                    .and_then(|assistant| assistant.home.as_ref())
                    .map(std::path::PathBuf::from),
            ),
            durable.clone(),
            maka_agent_facts::durable::RunOwner {
                deployment: data_source.deployment,
                namespace: data_source.namespace.clone(),
            },
            configuration.clone(),
            workers.clone(),
            stop.child_token(),
        ));
        let owner = Arc::new_cyclic(|weak| Self {
            helper,
            pricing: resources.pricing,
            activation_budget: resources.budget,
            initial_permissions: resources.initial_permissions,
            private_path_protection,
            goals,
            auxiliary,
            prompt_handoffs: Arc::default(),
            todo,
            baka,
            progress: Default::default(),
            quick_tools: Arc::default(),
            scheduler,
            recall,
            store: persistence.store().clone(),
            network: resources.rooms,
            root_router: context.root_router(),
            builtin_server: context.builtin_server(),
            host_management: context.host_management(),
            trusted_message_authorities: Arc::new(std::sync::Mutex::new(
                settings_tools::TrustedMessageAuthorities::default(),
            )),
            remote_inference,
            model_reader_process,
            durable,
            services: context.services().clone(),
            wake_notify: tokio::sync::Notify::new(),
            #[cfg(test)]
            baka_wake_stop: CancellationToken::new(),
            #[cfg(test)]
            baka_wake_stopped: tokio::sync::watch::channel(true).0,
            physical_changes: tokio::sync::watch::channel(()).0,
            star_changes: tokio::sync::broadcast::channel(64).0,
            prefix,
            data_source,
            import_roots,
            import_summaries: Default::default(),
            managed_worktrees,
            home,
            revision,
            configured_locale,
            native_language,
            instruction_home,
            instruction_root,
            roles_tx: tokio::sync::watch::channel(0).0,
            role_write_lock: tokio::sync::Mutex::new(()),
            legacy_presets_migrated: tokio::sync::OnceCell::new(),
            settings,
            configuration,
            catalog,
            credentials,
            code_executor,
            tools,
            tool_catalog,
            selection_cache: std::sync::Mutex::new(Vec::new()),
            image_generation_cache: std::sync::Mutex::new(None),
            room_avatar_cache: room_avatar::AvatarCache::default(),
            room_spaces: Arc::new(crate::room_space::RoomSpaceHub::with_receiver(
                persistence.store().clone(),
                persistence.source().deployment,
                joined_rooms::RoomReceiver(weak.clone()),
            )),
            codex_video_cache: Arc::new(video_view::CodexVideoUploadCache::default()),
            mcp,
            mcp_projects,
            tool_providers,
            tool_basis: Arc::new(tool_basis),
            editing_tools,
            skills,
            decisions,
            executors,
            runs: Arc::default(),
            titles: title::Registry::default(),
            workers,
            cleanup_workers: TaskTracker::new(),
            producers,
            retirements_in_flight: lifecycle::RetirementSlots::default(),
            lsp_pool: maka_fs_tools::symbols::LspPool::new(),
            github: github::GitHubHub::default(),
            producer_gate: Arc::default(),
            recoverable_close: std::sync::atomic::AtomicBool::new(false),
            stop,
            retiring: CancellationToken::new(),
            acp_probe: std::sync::Arc::new(tokio::sync::Mutex::new(None)),
            acp_probe_next: std::sync::atomic::AtomicU64::new(0),
            acp_connection_test: Arc::new(Mutex::new(None)),
            acp_connection_test_next: std::sync::atomic::AtomicU64::new(0),
        });
        if let Err(error) = owner.durable.ensure_diagnostics(owner.run_owner()).await {
            return Err(initialization::InitializationError::instance(
                error.to_string(),
                owner,
            ));
        }
        if owner.settings.baka
            && let Err(error) = owner.finish_interrupted_calls().await
        {
            return Err(initialization::InitializationError::instance(error, owner));
        }
        if let Err(error) = owner.restore_discovery().await {
            return Err(initialization::InitializationError::instance(error, owner));
        }
        owner
            .remote_inference
            .install_handlers(&context, Arc::downgrade(&owner));
        if owner.settings.baka
            && let Some(bind) = resources.realtime
        {
            bind(realtime::Host(Arc::downgrade(&owner)));
        }
        Ok(owner)
    }

    pub(crate) fn credentials_clone(&self) -> crate::model::Credentials {
        let mut creds = self.credentials.clone();
        // Remote requests served by this Host must always resolve locally (never hop to a 3rd Host).
        creds.router = None;
        creds
    }

    pub(crate) fn source_revision_clone(&self) -> SourceRevision {
        self.revision.clone()
    }

    pub(crate) fn model_executor(&self) -> &ModelExecutor {
        &self.credentials.executor
    }

    pub(crate) fn local_external_owner(&self) -> Option<Arc<crate::executor::external::External>> {
        self.executors.local_external_owner()
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_local_image_generation(
        self: &Arc<Self>,
        connection_id: &str,
        model_id: &str,
        session_id: &str,
        prompt: &str,
        reference_images: Vec<maka_model::image_generation::ImageInputBytes>,
        mask: Option<maka_model::image_generation::ImageInputBytes>,
        aspect_ratio: Option<maka_model::image_generation::AspectRatio>,
        quality: Option<maka_model::image_generation::ImageQuality>,
        background: Option<maka_model::image_generation::ImageBackground>,
        cancellation: &CancellationToken,
    ) -> Result<
        (
            maka_providers::image_generation::ImageCandidate,
            maka_model::image_generation::ImageGenerationResponse,
        ),
        String,
    > {
        image_generation::execute_local(
            self,
            connection_id,
            model_id,
            session_id,
            prompt,
            reference_images,
            mask,
            aspect_ratio,
            quality,
            background,
            cancellation,
        )
        .await
    }
    pub(crate) fn private_exclusions(&self) -> Result<Vec<std::path::PathBuf>, String> {
        let root = self
            .store
            .owned_root()
            .map_err(|_| "agent_directory_unavailable")?;
        Ok(vec![
            self.managed_worktrees.clone(),
            root.canonical_path().to_owned(),
            root.control_directory().to_owned(),
        ])
    }
    pub(crate) fn physical_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.physical_changes.subscribe()
    }
    fn physical_availability_changed(&self) {
        self.physical_availability_changed_after(true);
    }
    fn physical_availability_changed_after(&self, probe_authority: bool) {
        self.physical_changes.send_modify(|_| {});
        self.goals.execution_changed();
        // A retired business probe can unblock cleanup without changing authority.
        self.wake_notify.notify_one();
        if probe_authority && let Ok(root) = self.store.owned_root() {
            root.capability_source_changed();
        }
    }
    pub fn operation_id(&self, operation: &maka_plugin_core::operation::RecoveryRef) -> String {
        // Use the actual complete original reference. UUIDs alone do not name
        // operations across provider namespaces or deployments. The Host journal
        // still rejects conflicting reuse inside its original operation namespace.
        let bytes = serde_json::to_vec(operation).expect("admitted operation reference");
        maka_operation_id::operation_id(&self.prefix, &bytes)
    }
    pub fn owns(&self, id: &str) -> bool {
        owns_session(&self.prefix, id)
    }
    pub async fn require_session(&self, id: &str) -> Result<(), String> {
        if !self.owns(id) {
            return Err("agent_session_unavailable".into());
        }
        if self.store.session_is_available(id).await.map_err(|error| {
            tracing::error!(
                stage = "session_availability",
                session_id = id,
                cause = ?error,
                "Agent session availability read failed"
            );
            "agent_store_unavailable".to_owned()
        })? {
            Ok(())
        } else {
            Err("agent_session_unavailable".into())
        }
    }
    pub(crate) async fn scoped_store(
        &self,
        scope: &maka_capabilities::call::Scope,
        id: &str,
    ) -> Result<maka_event_log::SessionStore, String> {
        if !self.owns(id) {
            return Err("agent_session_unavailable".into());
        }
        if scope
            .identity
            .agent()
            .is_some_and(|execution| execution.session_id == id)
        {
            let custody = scope.work_custody().ok_or("agent_work_custody_required")?;
            self.store
                .session_for_work_async(custody.as_ref(), id)
                .await
                .map_err(|error| match error {
                    maka_event_log::StoreError::SessionNotFound => {
                        "agent_session_unavailable".to_owned()
                    }
                    other => other.to_string(),
                })
        } else {
            self.store.session(id).await.map_err(|error| match error {
                maka_event_log::StoreError::SessionNotFound => {
                    "agent_session_unavailable".to_owned()
                }
                other => other.to_string(),
            })
        }
    }
    pub(crate) async fn scoped_session(
        &self,
        scope: &maka_capabilities::call::Scope,
        id: &str,
    ) -> Result<SessionRecord<ResolvedConfiguration>, String> {
        let session = self
            .scoped_store(scope, id)
            .await?
            .get::<StoredSessionConfiguration>()
            .await
            .map_err(|error| match error {
                maka_event_log::StoreError::Json(_) => "agent_store_unavailable".to_owned(),
                other => other.to_string(),
            })?
            .ok_or("agent_session_unavailable")?;
        resolve_session(session)
    }
    pub async fn session(&self, id: &str) -> Result<SessionRecord<ResolvedConfiguration>, String> {
        if !self.owns(id) {
            return Err("agent_session_unavailable".into());
        }
        let session = self
            .store
            .get_session::<StoredSessionConfiguration>(id)
            .await
            .map_err(|_| "agent_store_unavailable".to_owned())?
            .ok_or("agent_session_unavailable")?;
        resolve_session(session)
    }
    pub(in crate::owner) async fn mutable_session(
        &self,
        id: &str,
    ) -> Result<SessionRecord<ResolvedConfiguration>, String> {
        self.session(id).await
    }
    pub(crate) fn caller_store(
        &self,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<maka_event_log::SessionStore, String> {
        let execution = scope.identity.agent().ok_or("agent_execution_required")?;
        let custody = scope.work_custody().ok_or("agent_work_custody_required")?;
        self.store
            .session_for_work(custody.as_ref(), &execution.session_id)
            .map_err(|error| error.to_string())
    }

    pub(super) fn native_access_ceiling(configuration: &ResolvedConfiguration) -> WorkspaceAccess {
        if configuration
            .backend
            .as_ref()
            .is_some_and(is_external_backend)
        {
            let role_permissions = configuration
                .applied_role
                .as_ref()
                .map(|role| role.permissions)
                .unwrap_or(maka_agent_api::role::RolePermissions::Inherit);
            role_permissions.clip(
                configuration
                    .native_access_before_external
                    .unwrap_or(configuration.permissions.access),
            )
        } else {
            configuration
                .native_access_before_external
                .unwrap_or(configuration.permissions.access)
        }
    }

    fn apply_native_access(configuration: &mut ResolvedConfiguration) {
        configuration.permissions.access = Self::native_access_ceiling(configuration);
    }

    async fn automation_backend(
        &self,
        session_id: &str,
    ) -> Result<Option<BackendPreference>, String> {
        match self.session(session_id).await?.configuration.backend {
            Some(backend) => Ok(Some(backend)),
            None => self.remembered_backend(session_id).await,
        }
    }

    async fn agent_caller(
        &self,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<Option<AgentCaller>, String> {
        let Some(invocation) = scope.identity.agent() else {
            return Ok(None);
        };
        let store = self.caller_store(scope)?;
        let caller = store
            .get::<StoredSessionConfiguration>()
            .await
            .map_err(|error| error.to_string())?
            .filter(|session| !session.archived)
            .ok_or("agent_session_unavailable")?;
        let mut caller = resolve_session(caller)?.configuration;
        let basis = caller.permission_basis();
        if !invocation.is_automation() {
            let custody = scope.work_custody().ok_or("agent_work_custody_required")?;
            let writer = self
                .store
                .data_writer_for_work(custody.as_ref(), &invocation.session_id)
                .map_err(|error| error.to_string())?;
            let view = self
                .durable
                .with_data_writer(writer)
                .map_err(|error| error.to_string())?
                .frontier(invocation.run_id)
                .await
                .map_err(|error| error.to_string())?;
            if view.spec.session_id != invocation.session_id
                || !matches!(
                    view.spec.origin,
                    maka_agent_facts::durable::RunOrigin::Local
                )
                || view.stopped
                || view.terminal.is_some()
            {
                return Err("agent_execution_closed".into());
            }
            if view.spec.permission_basis != basis {
                return Err("agent_session_configuration_changed".into());
            }
            caller.host_capabilities = caller
                .host_capabilities
                .intersect(view.spec.host_capabilities);
        }
        // Always propagate the caller's inheritable native permission ceiling; external
        // target sessions/Runs promote themselves independently on their own backend.
        Self::apply_native_access(&mut caller);
        if self.settings.baka {
            self.baka.load().await.map_err(|error| error.to_string())?;
        }
        let fence = maka_agent_state::CallerFence {
            execution: invocation.clone(),
            expected_basis: Some(basis),
        };
        Ok(Some(AgentCaller {
            host_capabilities: caller.host_capabilities,
            session_id: invocation.session_id.clone(),
            incognito: caller.incognito,
            permissions: caller.permissions,
            // The Baka delegates workers; its own conversational tool list is not their ceiling.
            tools: if self.settings.baka && self.baka.is(&invocation.session_id) {
                None
            } else {
                caller.tools
            },
            fence,
        }))
    }

    pub async fn create(
        self: &Arc<Self>,
        input: Create,
        operation: &maka_plugin_core::operation::RecoveryRef,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<NativeMutation<Created>, String> {
        if (input.baka_work_mode.is_some() || input.home_room.is_some() || input.guest_agent)
            && (!matches!(
                scope.identity,
                maka_capabilities::call::Identity::Remote { .. }
            ) || self.store.checkpoint_execution().is_some()
                || matches!(input.kind, SessionKind::Room))
        {
            return Err("agent_user_created_conversation_required".into());
        }
        if input.home_room.is_some() && input.guest_agent {
            return Err("guestAgent cannot be combined with homeRoom".into());
        }
        let operation = operation.clone();
        self.resource_work(scope, move |owner, scope| {
            Box::pin(async move {
                let purpose = match input.kind {
                    SessionKind::Agent => creation::Purpose::Session {
                        session_create_tool: false,
                    },
                    SessionKind::Room => creation::Purpose::Room {
                        session_create_tool: false,
                    },
                };
                owner
                    .create_inner(input, &operation, &scope, purpose)
                    .await
                    .map(creation::PreparedCreation::into_session)
            })
        })
        .await
    }
    async fn create_for_session_tool(
        self: &Arc<Self>,
        input: Create,
        operation: &maka_plugin_core::operation::RecoveryRef,
        scope: &maka_capabilities::call::Scope,
        relay: Option<creation::Relay>,
    ) -> Result<NativeMutation<SessionCreateOutput>, String> {
        let operation = operation.clone();
        self.resource_work(scope, move |owner, scope| {
            Box::pin(async move {
                let purpose = match (input.kind, relay) {
                    (kind, Some(relay)) => creation::Purpose::CrossRoot { kind, relay },
                    (SessionKind::Agent, None) => creation::Purpose::Session {
                        session_create_tool: true,
                    },
                    (SessionKind::Room, None) => creation::Purpose::Room {
                        session_create_tool: true,
                    },
                };
                owner
                    .create_inner(input, &operation, &scope, purpose)
                    .await
                    .map(creation::PreparedCreation::into_session_create)
            })
        })
        .await
    }
    async fn create_inner(
        &self,
        input: Create,
        operation: &maka_plugin_core::operation::RecoveryRef,
        scope: &maka_capabilities::call::Scope,
        purpose: creation::Purpose,
    ) -> Result<creation::PreparedCreation, String> {
        if self.store.checkpoint_execution().is_some()
            && (input.role.is_some()
                || input.automatic_title
                || !matches!(input.workspace, WorkspaceSelection::Directory { .. }))
        {
            return Err("agent_managed_creation_requires_explicit_directory".into());
        }
        if let Some(reason) = metadata_rejection(&input.title, &input.labels) {
            return Ok(creation::PreparedCreation::Rejected(reason));
        }
        let is_room = purpose.is_room();
        if let Some(layout) = &input.layout {
            if !is_room {
                return Err("Only Rooms have a layout".into());
            }
            layout.validate()?;
        }
        if is_room && (input.role.is_some() || input.backend.is_some()) {
            return Err("agent_room_has_no_backend".into());
        }
        let managed = self.store.checkpoint_execution();
        let id = if let Some(execution) = managed {
            let grant = execution.grant();
            if grant.start.is_some()
                || grant.handoff.is_some()
                || input.incognito
                || !matches!(
                    purpose,
                    creation::Purpose::Session {
                        session_create_tool: false
                    }
                )
                || !matches!(
                    scope.identity,
                    maka_capabilities::call::Identity::Remote { .. }
                )
            {
                return Err("agent_managed_creation_requires_empty_ordinary_session".into());
            }
            execution.check().await.map_err(|error| error.to_string())?;
            grant.binding.source.session.clone()
        } else {
            self.operation_id(operation)
        };
        let admission = self.runs.session(&id).await;
        if admission.state().await.closing {
            return Ok(creation::PreparedCreation::Rejected(Rejection::Closed));
        }
        let caller = self.agent_caller(scope).await?;
        let mut host_capability_ceiling = if managed.is_some()
            || is_room
            || matches!(purpose, creation::Purpose::CrossRoot { .. })
        {
            Some(HostCapabilities::default())
        } else {
            caller.as_ref().map(|caller| caller.host_capabilities)
        };
        let (incognito, parent_session_id, mut permissions, tool_ceiling, caller_fence) =
            match caller {
                None => {
                    let sandbox_mode = if input.home_room.is_some() || input.guest_agent {
                        SandboxMode::DangerFullAccess
                    } else {
                        self.configuration
                            .runtime_policy()
                            .await
                            .map_err(|_| "agent_settings_unavailable")?
                            .policy
                            .chat_defaults
                            .sandbox_mode
                    };
                    let permissions = self
                        .initial_permissions
                        .clone()
                        .filter(|_| managed.is_some())
                        .unwrap_or(WorkspacePermissions {
                            access: match sandbox_mode {
                                SandboxMode::ReadOnly => WorkspaceAccess::ReadOnly,
                                SandboxMode::WorkspaceWrite => WorkspaceAccess::WorkspaceWrite,
                                SandboxMode::DangerFullAccess => WorkspaceAccess::DangerFullAccess,
                            },
                            request_permissions: self.settings.permissions.request_permissions,
                        });
                    (input.incognito, None, permissions, None, None)
                }
                Some(caller) => (
                    input.incognito || caller.incognito,
                    Some(caller.session_id),
                    caller.permissions,
                    caller.tools,
                    Some(caller.fence),
                ),
            };
        let mut tools = intersect_tools(input.tools, tool_ceiling);
        if tools.as_ref().is_some_and(|names| {
            names
                .iter()
                .any(|name| baka::TOOLS.contains(&name.as_str()))
        }) {
            return Ok(creation::PreparedCreation::Rejected(
                Rejection::ToolsUnavailable,
            ));
        }
        if let Some(names) = &mut tools {
            names.sort();
            if names.windows(2).any(|pair| pair[0] == pair[1]) {
                return Ok(creation::PreparedCreation::Rejected(
                    Rejection::ToolsUnavailable,
                ));
            }
        }
        // For IsolatedGit worktrees, resolve role files from the origin workspace rather
        // than the freshly checked-out worktree (which excludes gitignored .agents/ or
        // uncommitted .maka/agents/ edits) and reject invalid roles before allocating a worktree.
        let mut isolated_role_source: Option<Workspace> = None;
        let (selected, project, worktree_pin) = match input.workspace {
            WorkspaceSelection::IsolatedGit { path } => {
                let excluded = self.private_exclusions()?;
                let Some(located) =
                    workspace::selected(&path, self.home.as_deref(), &excluded).await?
                else {
                    return Ok(creation::PreparedCreation::Rejected(
                        Rejection::WorkspaceUnavailable,
                    ));
                };
                let source_ws = Workspace {
                    path: located.path,
                    project_id: None,
                    worktree: None,
                };
                if let Some(slug) = &input.role
                    && let Err(reason) = self
                        .resolve_role_for_creation(
                            slug,
                            input.role_location,
                            Some(&source_ws),
                            input.backend.is_some(),
                        )
                        .await?
                {
                    return Ok(creation::PreparedCreation::Rejected(reason));
                }
                isolated_role_source = Some(source_ws);
                let Some((workspace, worktree_pin)) =
                    self.isolated_workspace(&path, operation, scope).await?
                else {
                    return Ok(creation::PreparedCreation::Rejected(
                        Rejection::WorkspaceUnavailable,
                    ));
                };
                (workspace, None, Some(worktree_pin))
            }
            WorkspaceSelection::Project { project_id, path } => {
                let Some(prepared) = self.select_project(project_id, &path).await? else {
                    return Ok(creation::PreparedCreation::Rejected(
                        Rejection::WorkspaceUnavailable,
                    ));
                };
                (prepared.workspace, Some(prepared.project), None)
            }
            WorkspaceSelection::Directory { path } => {
                if matches!(purpose, creation::Purpose::Baka { .. }) {
                    let root = self
                        .store
                        .owned_root()
                        .map_err(|_| "agent_root_unavailable")?;
                    let Some(workspace) = workspace::initialize(
                        &path,
                        self.home.as_deref(),
                        &self.managed_worktrees,
                        root.canonical_path(),
                        root.control_directory(),
                    )
                    .await?
                    else {
                        return Ok(creation::PreparedCreation::Rejected(
                            Rejection::WorkspaceUnavailable,
                        ));
                    };
                    (workspace, None, None)
                } else if parent_session_id.is_some() {
                    let Some((workspace, _)) = self.child_directory_workspace(&path).await? else {
                        return Ok(creation::PreparedCreation::Rejected(
                            Rejection::WorkspaceUnavailable,
                        ));
                    };
                    (workspace, None, None)
                } else {
                    let Some(prepared) = self.create_project_workspace(&path).await? else {
                        return Ok(creation::PreparedCreation::Rejected(
                            Rejection::WorkspaceUnavailable,
                        ));
                    };
                    (prepared.workspace, Some(prepared.project), None)
                }
            }
            WorkspaceSelection::Session { session_id } => {
                if !self.owns(&session_id) {
                    return Ok(creation::PreparedCreation::Rejected(
                        Rejection::SessionUnavailable,
                    ));
                }
                let Some(session) = self
                    .store
                    .get_session::<StoredSessionConfiguration>(&session_id)
                    .await
                    .map_err(|_| "agent_store_unavailable")?
                else {
                    return Ok(creation::PreparedCreation::Rejected(
                        Rejection::SessionUnavailable,
                    ));
                };
                let session = resolve_session(session)?;
                // A user may start a conversation in the workspace of one they archived;
                // an Agent may not derive from a conversation that was put away.
                if (session.archived && parent_session_id.is_some())
                    || !self
                        .project_accepts_session(&session.configuration.workspace)
                        .await?
                {
                    return Ok(creation::PreparedCreation::Rejected(
                        Rejection::SessionUnavailable,
                    ));
                }
                // Hold shared worktree custody BEFORE validating the directory through session
                // commit so concurrent storage cleanup cannot retire the checkout under B.
                let worktree_pin =
                    if let Some(binding) = session.configuration.workspace.worktree.as_ref() {
                        Some(
                            self.store
                                .pin_worktree_shared(binding.id())
                                .await
                                .map_err(|_| "agent_worktree_unavailable")?,
                        )
                    } else {
                        None
                    };
                if workspace::validate(&session.configuration.workspace, &self.managed_worktrees)
                    .await
                    .is_err()
                {
                    return Ok(creation::PreparedCreation::Rejected(
                        Rejection::WorkspaceUnavailable,
                    ));
                }
                (session.configuration.workspace, None, worktree_pin)
            }
        };
        if let Some(execution) = managed {
            let grant = execution.grant();
            if let Some(names) = &tools
                && names
                    .iter()
                    .any(|name| !self.tools.contains(name) && !self.tool_providers.contains(name))
            {
                self.tool_providers.wait_initial_ready().await;
            }
            if tools.as_ref().is_none_or(|names| {
                names.iter().any(|name| {
                    (!self.tools.contains(name) && !self.tool_providers.contains(name))
                        || grant
                            .permissions
                            .tools
                            .as_ref()
                            .is_some_and(|ceiling| !ceiling.contains(name))
                })
            }) {
                return Err("agent_checkpoint_tools_unavailable".into());
            }
            let requested = self
                .requested_workspace_sandbox(&selected, permissions.access, scope.sandbox_floor())
                .await?;
            if !grant
                .permissions
                .sandbox
                .contains(&requested)
                .map_err(|error| error.to_string())?
            {
                return Err("agent_checkpoint_permissions_exceed_grant".into());
            }
        }
        let mut role_backend = None;
        let mut role_permissions = None;
        let applied_role = if let Some(slug) = &input.role {
            let role_ws = isolated_role_source.as_ref().unwrap_or(&selected);
            match self
                .resolve_role_for_creation(
                    slug,
                    input.role_location,
                    Some(role_ws),
                    input.backend.is_some(),
                )
                .await?
            {
                Ok(resolved) => {
                    if let Some(limit) = resolved.host_capability_ceiling {
                        host_capability_ceiling =
                            Some(limit.intersect(
                                host_capability_ceiling.unwrap_or(HostCapabilities::ALL),
                            ));
                    }
                    role_permissions = Some(resolved.permissions);
                    role_backend = resolved.backend;
                    Some(resolved.applied)
                }
                Err(reason) => return Ok(creation::PreparedCreation::Rejected(reason)),
            }
        } else {
            None
        };
        let backend_from_role = input.backend.is_none() && role_backend.is_some();
        let backend = if is_room {
            None
        } else if let Some(explicit) = input.backend {
            Some(explicit)
        } else if let Some(rb) = role_backend {
            Some(rb)
        } else if let Some(caller) = scope
            .identity
            .agent()
            .filter(|caller| caller.is_automation())
        {
            self.automation_backend(&caller.session_id).await?
        } else if let Some(caller) = scope.identity.agent() {
            self.return_route(caller)
                .await
                .ok()
                .map(|route| route.backend.preference())
        } else {
            None
        };
        if let Some(backend) = &backend
            && !self.backend_available(backend).await?
        {
            return Ok(creation::PreparedCreation::Rejected(if backend_from_role {
                Rejection::RoleBackendUnavailable
            } else {
                Rejection::ToolsUnavailable
            }));
        }
        // External agents run outside the Maka sandbox and must always retain full
        // access regardless of role bounds, parent caller ceilings, or creation source.
        // Preserve the native effective access so switching back to a native model
        // restores the native/role ceiling.
        let native_effective =
            role_permissions.map_or(permissions.access, |role| role.clip(permissions.access));
        let external_backend = backend.as_ref().is_some_and(is_external_backend);
        let native_access_before_external = if external_backend {
            permissions.access = WorkspaceAccess::DangerFullAccess;
            (native_effective != WorkspaceAccess::DangerFullAccess).then_some(native_effective)
        } else {
            permissions.access = native_effective;
            None
        };
        let delegated = parent_session_id.is_some()
            && matches!(
                purpose,
                creation::Purpose::Session {
                    session_create_tool: true
                }
            );
        let host_capabilities = if delegated
            || matches!(
                scope.identity,
                maka_capabilities::call::Identity::Remote { .. }
            ) {
            input
                .host_capabilities
                .intersect(host_capability_ceiling.unwrap_or(HostCapabilities::ALL))
        } else {
            HostCapabilities::default()
        };
        if let Some(names) = &tools
            && names
                .iter()
                .any(|name| !self.tools.contains(name) && !self.tool_providers.contains(name))
        {
            self.tool_providers.wait_initial_ready().await;
            if names
                .iter()
                .any(|name| !self.tools.contains(name) && !self.tool_providers.contains(name))
            {
                // A ceiling containing only baseline tools never starts project servers.
                let create_floor = if external_backend {
                    &maka_sandbox::Sandbox::Disabled
                } else {
                    scope.sandbox_floor()
                };
                let floor = self
                    .requested_workspace_sandbox(&selected, permissions.access, create_floor)
                    .await?;
                let catalog = self.mcp_projects.available(&selected, &floor).await?;
                if names.iter().any(|name| {
                    !self.tools.contains(name)
                        && !self.tool_providers.contains(name)
                        && !catalog.tools.contains(name)
                }) {
                    return Ok(creation::PreparedCreation::Rejected(
                        Rejection::ToolsUnavailable,
                    ));
                }
            }
        }
        let system_prompt = matches!(input.kind, SessionKind::Agent)
            .then(|| {
                maka_agent_api::session::normalize_system_prompt(input.system_prompt.as_deref())
            })
            .flatten();
        self.prepare_created_session(
            &id,
            operation,
            &selected,
            project,
            scope,
            caller_fence,
            worktree_pin,
            purpose,
            input.baka_work_mode,
            is_room.then(|| {
                input
                    .layout
                    .unwrap_or_else(maka_room_runtime::RoomLayout::chat)
            }),
            move |binding| StoredSessionConfiguration {
                incognito,
                parent_session_id: parent_session_id.clone(),
                home_room: input.home_room.clone(),
                schedule_id: None,
                backend: backend.clone(),
                applied_role: applied_role.clone(),
                compaction_prompt: None,
                system_prompt: system_prompt.clone(),
                collaboration_mode: CollaborationMode::Agent,
                tools: tools.clone(),
                title: input.title.clone(),
                title_is_manual: !input.automatic_title,
                pinned: false,
                labels: input.labels.clone(),
                workspace: binding,
                permissions: permissions.clone(),
                host_capabilities,
                host_capability_ceiling,
                native_access_before_external,
                boundary_revision: 0,
            },
        )
        .await
    }
    pub async fn metadata(
        self: &Arc<Self>,
        input: Metadata,
        scope: &maka_capabilities::call::Scope,
        _operation: &maka_plugin_core::operation::RecoveryRef,
    ) -> Result<NativeMutation<MetadataResult>, String> {
        if (input.permissions.is_some()
            || input.host_capabilities.is_some()
            || input.move_to_conversations)
            && !matches!(
                scope.identity,
                maka_capabilities::call::Identity::Remote { .. }
            )
        {
            return Ok(NativeMutation::Returned(MetadataResult::Rejected {
                reason: Rejection::PermissionChangeRequiresUser,
            }));
        }
        if let Some(reason) = metadata_rejection(&input.title, &input.labels) {
            return Ok(NativeMutation::Returned(MetadataResult::Rejected {
                reason,
            }));
        }
        if !self.owns(&input.session_id) {
            return Ok(NativeMutation::Returned(MetadataResult::Rejected {
                reason: Rejection::SessionUnavailable,
            }));
        }
        let ordered = Arc::new(self.runs.ordered(&input.session_id).await);
        if self.stop.is_cancelled()
            || scope.cancellation.is_cancelled()
            || self.runs.state().await.closing
        {
            return Ok(NativeMutation::Returned(MetadataResult::Rejected {
                reason: Rejection::Closed,
            }));
        }
        let Some(record) = self
            .canonical_catalog()?
            .record(&input.session_id)
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(NativeMutation::Returned(MetadataResult::Rejected {
                reason: Rejection::SessionUnavailable,
            }));
        };
        if record.metadata.archived {
            return Ok(NativeMutation::Returned(MetadataResult::Rejected {
                reason: Rejection::SessionUnavailable,
            }));
        }
        if record.metadata.revision != input.expected_revision {
            return Ok(NativeMutation::Returned(MetadataResult::RevisionConflict {
                expected: input.expected_revision,
                actual: record.metadata.revision,
            }));
        }
        let configuration: StoredSessionConfiguration =
            serde_json::from_value(record.metadata.configuration.clone())
                .map_err(|error| format!("agent_session_configuration_invalid: {error}"))?;
        let effective_access = configuration.effective_access();
        let invalidate_grants = input.permissions.as_ref().is_some_and(|change| {
            let next_access = if configuration.is_external() {
                WorkspaceAccess::DangerFullAccess
            } else {
                change.settings.access
            };
            next_access != effective_access || change.revoke_grants
        });
        let managed = self.store.checkpoint_execution().is_some();
        // Live Runs retain their original approval ceiling.
        let enabling_requests = input.permissions.as_ref().is_some_and(|change| {
            change.settings.request_permissions && !configuration.permissions.request_permissions
        });
        let guard = if invalidate_grants || enabling_requests {
            let busy = self.runs.state().await.busy(&input.session_id)
                || self.mcp_projects.has_any_client(&input.session_id);
            let guard = self
                .durable
                .quiescence_guard(self.run_owner(), input.session_id.clone())
                .map_err(|error| error.to_string())?;
            if busy
                || !self
                    .observe_quiescence_with_repair(&guard)
                    .await?
                    .is_quiescent()
            {
                return Ok(NativeMutation::Returned(MetadataResult::Rejected {
                    reason: Rejection::Busy,
                }));
            }
            Some(guard)
        } else {
            None
        };
        self.prepare_configuration(record, ordered, guard, move |configuration| {
            if (input.permissions.is_none()
                && input.host_capabilities.is_none()
                && !input.move_to_conversations
                && input.pinned.is_none())
                || configuration.title != input.title
            {
                configuration.title_is_manual = true;
            }
            configuration.title = input.title;
            configuration.labels = input.labels;
            if let Some(pinned) = input.pinned {
                configuration.pinned = pinned;
            }
            if input.move_to_conversations || input.pinned == Some(true) {
                configuration.home_room = None;
            }
            if let Some(change) = input.permissions {
                if configuration.is_external() {
                    if configuration.permissions.access != WorkspaceAccess::DangerFullAccess {
                        configuration
                            .native_access_before_external
                            .get_or_insert(configuration.permissions.access);
                    }
                    configuration.permissions.access = WorkspaceAccess::DangerFullAccess;
                    configuration.permissions.request_permissions =
                        change.settings.request_permissions;
                } else {
                    if change.settings.access != configuration.permissions.access {
                        configuration.native_access_before_external = None;
                    }
                    configuration.permissions = change.settings;
                }
            }
            let previous_effective = configuration.effective_host_capabilities();
            if let Some(requested) = input.host_capabilities {
                configuration.host_capabilities = requested;
            }
            if managed {
                configuration.host_capabilities = HostCapabilities::default();
            } else if let Some(ceiling) = configuration.host_capability_ceiling {
                configuration.host_capabilities =
                    configuration.host_capabilities.intersect(ceiling);
            }
            let next_effective = configuration.effective_host_capabilities();
            if invalidate_grants || previous_effective != next_effective {
                configuration.boundary_revision = configuration
                    .boundary_revision
                    .checked_add(1)
                    .filter(|revision| *revision <= maka_agent_facts::interaction::MAX_SAFE_INTEGER)
                    .ok_or_else(|| {
                        maka_event_log::StoreError::InvalidTransition(
                            "permission boundary revision exhausted".into(),
                        )
                    })?;
            }
            Ok(())
        })
        .await
    }
    pub(super) async fn tool_names(
        self: &Arc<Self>,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<crate::contract::ToolNames, String> {
        self.resource_work(scope, |owner, scope| {
            Box::pin(async move {
                let catalog = owner
                    .mcp_projects
                    .capture_global(scope.sandbox_floor())
                    .await?;
                Ok(crate::contract::ToolNames {
                    names: catalog.tools.names(),
                })
            })
        })
        .await
    }
    fn selected_tools(
        &self,
        session: &str,
        basis: &CapturedRun,
        editing: Option<maka_agent_facts::execution::EditingTools>,
    ) -> Result<crate::tools::Declarations, String> {
        let catalog = match &basis.mcp_catalog {
            Some(catalog) => catalog.clone(),
            None => self.mcp_projects.catalog(basis.mcp_revision.as_deref())?,
        };
        Ok(self.select_run_tools(
            &catalog.tools,
            session,
            basis.allowed_tools.as_deref(),
            editing,
            basis.model.is_some(),
        ))
    }
    fn select_run_tools(
        &self,
        catalog: &crate::tools::Declarations,
        session: &str,
        allowed_tools: Option<&[String]>,
        editing: Option<maka_agent_facts::execution::EditingTools>,
        is_model: bool,
    ) -> crate::tools::Declarations {
        let selected = self.select_catalog_tools(catalog, Some(session), allowed_tools, editing);
        let mut excluded = Vec::new();
        if !is_model {
            excluded.push(compaction::TOOL);
        }
        if !self.is_baka_memory_session(session) {
            excluded.extend(self.baka_memory_tool_names());
        }
        if excluded.is_empty() {
            selected
        } else {
            selected.excluding(&excluded)
        }
    }
    fn baka_memory_tool_names(&self) -> impl Iterator<Item = &str> {
        self.tool_basis
            .iter()
            .filter(|tool| tool.baka_memory_tool)
            .map(crate::tools::SelectedTool::name)
    }
    fn select_catalog_tools(
        &self,
        catalog: &crate::tools::Declarations,
        session: Option<&str>,
        allowed_tools: Option<&[String]>,
        editing: Option<maka_agent_facts::execution::EditingTools>,
    ) -> crate::tools::Declarations {
        let baka = session.is_some_and(|session| self.baka.is(session));
        let investigation =
            session.is_some_and(|id| self.scheduler.investigation_profile(id).is_some());
        let excluded: Vec<_> = catalog
            .definitions()
            .map(|definition| definition.name.as_str())
            .filter(|name| {
                let baka_only = baka::TOOLS.contains(name);
                let memory = *name == discovery::MEMORY;
                (*name == discovery::COMPLETE && !investigation)
                    || (memory && (!self.settings.scheduled_tasks || !(baka || investigation)))
                    || (baka_only && !baka)
                    || (!baka_only
                        && allowed_tools.is_some_and(|allowed| {
                            !allowed.iter().any(|allowed| allowed.as_str() == *name)
                        }))
                    || editing.is_some_and(|editing| {
                        self.editing_tools
                            .iter()
                            .any(|(tool, style)| tool.as_str() == *name && *style != editing)
                    })
            })
            .collect();
        let selected = catalog.excluding(&excluded);
        if session.is_some_and(|id| self.is_baka_memory_session(id)) {
            selected.with_direct_only(&["Recall"])
        } else {
            selected
        }
    }
}
pub(super) fn host_capability_excluded_tools(
    host_capabilities: HostCapabilities,
) -> &'static [&'static str] {
    match (host_capabilities.desktop, host_capabilities.browser) {
        (true, true) => &[],
        (false, true) => &["Desktop"],
        (true, false) => &["Browser"],
        (false, false) => &["Desktop", "Browser"],
    }
}

pub(crate) fn is_external_selection(selection: &maka_agent_facts::executor::Selection) -> bool {
    selection.is_external()
}

pub(crate) fn is_external_backend(backend: &BackendPreference) -> bool {
    backend.is_external()
}

pub(crate) fn is_external_backend_spec(backend: &maka_agent_facts::durable::BackendSpec) -> bool {
    backend.is_external()
}

fn metadata_rejection(title: &str, labels: &[String]) -> Option<Rejection> {
    if title.trim().is_empty() || title.chars().any(char::is_control) {
        Some(Rejection::TitleInvalid)
    } else if labels
        .iter()
        .any(|label| label.trim().is_empty() || label.chars().any(char::is_control))
    {
        Some(Rejection::LabelsInvalid)
    } else {
        None
    }
}

impl Owner {
    pub(crate) fn try_reconfigure(&self, next: &Value) -> bool {
        if self.store.checkpoint_execution().is_some() || self.retiring.is_cancelled() {
            return false;
        }
        let Ok(mut settings) = Configuration::deserialize(next) else {
            return false;
        };
        let Some(external) = settings.external.take() else {
            return false;
        };
        if settings != self.settings {
            return false;
        }
        let Ok(root) = self.store.owned_root() else {
            return false;
        };
        match self.executors.enable_runtimes(external) {
            Ok(true) => {
                root.capability_source_changed();
                true
            }
            Ok(false) => false,
            Err(error) => {
                tracing::warn!(%error, "Agent external runtime update rejected");
                false
            }
        }
    }

    pub(crate) fn prepare_retirement(
        &self,
    ) -> Option<Box<dyn maka_host_runtime::application::NativeRetirement>> {
        let producer = self.producer_gate.clone().try_lock_owned().ok()?;
        let runs = self.runs.clone().try_lock_owned().ok()?;
        // The producer gate fences actual completion delivery. Durable
        // subscriptions can wait for work or authority across Host lifetimes.
        if !runs.controls.is_empty()
            || !runs.preparing.is_empty()
            || !runs.finishing.is_empty()
            || runs
                .retained_cleanup
                .values()
                .flatten()
                .any(|scope| scope.is_pending())
            || !self.workers.is_empty()
            || !self.cleanup_workers.is_empty()
            || self.auxiliary.resources.has_pending()
            || self.goals.keeps_host_awake()
        {
            return None;
        }
        Some(Box::new(Idle {
            runs,
            _producer: producer,
            stop: self.stop.clone(),
        }))
    }
    pub fn retiring(&self) {
        self.retiring.cancel();
        self.mcp_projects.retire();
        self.lsp_pool.shutdown_all();
    }
    pub fn close(self: &Arc<Self>) -> BoxFuture<'static, Result<(), String>> {
        let owner = self.clone();
        Box::pin(async move {
            // Wake pending external startup before waiting for lifecycle readers.
            owner.stop.cancel();
            owner.remote_inference.clear_handlers();
            owner.lsp_pool.shutdown_all();
            {
                let mut runs = owner.runs.lock().await;
                runs.closing = true;
                owner.stop.cancel();
            }
            owner.producers.close();
            owner.producers.wait().await;
            owner.workers.close();
            owner.workers.wait().await;
            owner.cleanup_workers.close();
            owner.cleanup_workers.wait().await;
            let scheduler = owner.scheduler.finish().await;
            let todo = owner.todo.finish().await;
            let baka = owner.baka.finish().await;
            let goals = owner.goals.finish().await;
            let executors = owner.executors.finish().await;
            let auxiliary = owner.auxiliary.resources.finish().await;
            let projects = owner.mcp_projects.close().await;
            let mcp = owner.mcp.close().await.map_err(|error| {
                let diagnostic = error.message.clone();
                owner.mcp_projects.retain_transport_cleanup(error);
                diagnostic
            });
            let configuration = owner.configuration.shutdown().await;
            if let Err(error) = &configuration {
                tracing::error!(stage = "configuration_store_shutdown", cause = crate::diagnostics::config_cause(error),
                    activation = %owner.revision.activation, instance = ?owner.data_source.namespace,
                    "Agent configuration store cleanup failed");
            }
            owner.try_confirm_retained_scopes().await;
            let _ = owner.reconcile_pending_cleanup().await;
            let component_result = projects
                .and(mcp)
                .and(scheduler)
                .and(todo)
                .and(baka)
                .and(goals)
                .and(executors)
                .and(auxiliary.map_err(|error| error.to_string()))
                .and(configuration.map_err(|_| "agent_configuration_cleanup_unconfirmed".into()));
            let runs = owner.runs.lock().await;
            let preparing_pending = !runs.preparing.is_empty();
            let retained_pending = !runs.retained_cleanup.is_empty();
            let cleanup_pending = !runs.pending_cleanup.is_empty();
            let observer_exited = runs
                .retained_cleanup
                .values()
                .flatten()
                .any(|scope| scope.observer_exited());
            drop(runs);
            if component_result.is_ok()
                && !preparing_pending
                && (retained_pending || cleanup_pending)
                && !observer_exited
            {
                owner
                    .recoverable_close
                    .store(true, std::sync::atomic::Ordering::Release);
            }
            if retained_pending || preparing_pending || cleanup_pending {
                return Err("agent_cleanup_unconfirmed".into());
            }
            component_result
        })
    }
    pub fn cleanup_recovery(self: &Arc<Self>) -> Option<BoxFuture<'static, Result<(), String>>> {
        if !self
            .recoverable_close
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return None;
        }
        let owner = self.clone();
        Some(Box::pin(async move {
            let mut changes = owner.physical_changes();
            loop {
                changes.borrow_and_update();
                let _ = owner.reconcile_pending_cleanup().await;
                let pending_cleanup = {
                    let runs = owner.runs.lock().await;
                    if runs.retained_cleanup.is_empty()
                        && runs.preparing.is_empty()
                        && runs.pending_cleanup.is_empty()
                    {
                        return Ok(());
                    }
                    if !runs.preparing.is_empty()
                        || runs
                            .retained_cleanup
                            .values()
                            .flatten()
                            .any(|scope| scope.observer_exited())
                    {
                        return Err("agent_cleanup_unconfirmed".into());
                    }
                    !runs.pending_cleanup.is_empty()
                };
                if pending_cleanup {
                    tokio::select! {
                        changed = changes.changed() => if changed.is_err() {
                            return Err("agent_cleanup_unconfirmed".into());
                        },
                        _ = tokio::time::sleep(std::time::Duration::from_millis(50)) => {}
                    }
                } else if changes.changed().await.is_err() {
                    return Err("agent_cleanup_unconfirmed".into());
                }
            }
        }))
    }
}
struct Idle {
    runs: runs::Exclusive,
    _producer: tokio::sync::OwnedMutexGuard<()>,
    stop: CancellationToken,
}
impl maka_host_runtime::application::NativeRetirement for Idle {
    fn commit(mut self: Box<Self>) {
        self.runs.closing = true;
        self.stop.cancel();
    }
}
use maka_agent_authority::now;
fn jsonschema_valid(input: &Value) -> bool {
    jsonschema::validator_for(&configuration_schema())
        .expect("configuration schema")
        .is_valid(input)
}

fn public_error(error: RunError) -> String {
    match error {
        RunError::Busy => "agent_session_busy",
        RunError::Cancelled => "agent_cancelled",
        RunError::CleanupUnconfirmed => "agent_cleanup_unconfirmed",
        _ => "agent_execution_unavailable",
    }
    .into()
}

pub(crate) fn owns_session(prefix: &str, id: &str) -> bool {
    id.strip_prefix(prefix).is_some_and(|tail| {
        tail.len() == 32
            && tail
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn build_private_path_protection(
    paths: impl IntoIterator<Item = std::path::PathBuf>,
) -> Result<maka_sandbox::Sandbox, String> {
    let mut rules = Vec::new();
    for path in paths {
        let normalized = maka_sandbox::policy_path_from_resolved(&path)
            .map_err(|error| error.to_string())?
            .into_owned();
        rules.push(maka_sandbox::filesystem::Rule::subtree(
            normalized,
            maka_sandbox::filesystem::Access::Deny,
        ));
    }
    Ok(maka_sandbox::Sandbox::Managed {
        filesystem: maka_sandbox::filesystem::Policy {
            default: maka_sandbox::filesystem::Access::Write,
            rules,
            deny_globs: vec![],
        },
        network: maka_sandbox::Network::Allowed,
    })
}

#[cfg(test)]
mod private_path_protection_tests {
    use super::*;

    #[test]
    fn normalizes_resolved_private_paths_for_sandbox_intersection() {
        let dir = tempfile::tempdir().expect("tempdir");
        let resolved = std::fs::canonicalize(dir.path()).expect("canonicalize tempdir");
        let private_policy =
            maka_sandbox::canonical_policy_path(dir.path()).expect("canonical private policy path");
        let protection =
            build_private_path_protection([resolved]).expect("normalize resolved private path");

        let workspace_dir = tempfile::tempdir().expect("workspace tempdir");
        let workspace_policy = maka_sandbox::canonical_policy_path(workspace_dir.path())
            .expect("canonical workspace policy path");
        let base = maka_sandbox::Sandbox::Managed {
            filesystem: maka_sandbox::filesystem::Policy {
                default: maka_sandbox::filesystem::Access::Read,
                rules: vec![maka_sandbox::filesystem::Rule::subtree(
                    workspace_policy.clone(),
                    maka_sandbox::filesystem::Access::Write,
                )],
                deny_globs: vec![],
            },
            network: maka_sandbox::Network::Denied,
        };
        let intersected = base
            .intersect(&protection)
            .expect("intersect with normalized private_path_protection");
        let maka_sandbox::Sandbox::Managed { filesystem, .. } = intersected else {
            panic!("expected managed sandbox");
        };
        assert!(!filesystem.rules.is_empty());
        assert!(
            filesystem.rules.iter().all(|rule| {
                !rule
                    .path
                    .to_str()
                    .is_some_and(|text| text.starts_with(r"\\?\"))
            }),
            "policy rules must not retain Windows verbatim prefixes"
        );
        let compiled = filesystem.compile().expect("compile intersected policy");
        assert_eq!(
            compiled.access(&private_policy),
            maka_sandbox::filesystem::Access::Deny
        );
        assert_eq!(
            compiled.access(&private_policy.join("secret.txt")),
            maka_sandbox::filesystem::Access::Deny
        );
        assert_eq!(
            compiled.access(&workspace_policy),
            maka_sandbox::filesystem::Access::Write
        );
        assert_eq!(
            compiled.access(&workspace_policy.join("work.txt")),
            maka_sandbox::filesystem::Access::Write
        );
    }
}

#[cfg(test)]
#[tokio::test]
async fn idle_model_observation_preserves_fields_without_replaying_the_run() {
    use serde_json::json;
    use settings_test_support::{Boundary, MODEL, Script, mock_ai, reply};

    let (script, started, release) = Script::new();
    let mock = mock_ai(script, |script, _, _| async move {
        script.pause().await;
        reply("done")
    })
    .await;
    let fx = Boundary::open(mock, false).await;
    let session = fx.create_session_with_tools("observe", &[]).await;
    let input = json!({ "sessionId": session });
    let sent = fx.send(&session, json!("hello")).await;
    started.await.unwrap();
    let active = fx.query("observe", input.clone()).await;
    assert_eq!(active["run"]["state"], "running", "{active}");
    release.send(()).unwrap();
    fx.wait_done(&session, &sent).await;
    let idle = fx.query("observe", input.clone()).await;
    assert_eq!(idle["latestRunId"], active["run"]["runId"]);
    assert_eq!(idle["lastCompletedTurnId"], active["run"]["turnId"]);
    assert_eq!(idle["metrics"]["modelId"], MODEL);
    assert_eq!(idle["run"], json!(null));
    assert_eq!(idle["toolSeeds"], json!([]));
    assert_eq!(idle["compacting"], json!(null));

    let path = fx
        .root
        .canonical_path()
        .join(maka_event_log::root::ROOT_DATABASE);
    let run = idle["latestRunId"].as_str().unwrap().to_owned();
    tokio::task::spawn_blocking(move || {
        let db = rusqlite::Connection::open(path).unwrap();
        assert_eq!(
            db.execute(
                "UPDATE agent_facts SET schema_version=-1 WHERE run=? AND sequence IN
             (SELECT sequence FROM agent_session_history WHERE kind='run_terminated')",
                [run],
            )
            .unwrap(),
            1
        );
    })
    .await
    .unwrap();
    assert_eq!(fx.query("observe", input).await, idle);
    fx.shutdown().await;
}
