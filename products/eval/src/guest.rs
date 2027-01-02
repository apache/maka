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

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::io::SeekFrom;
use std::num::{NonZeroU32, NonZeroU64};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use maka_agent_api::contract::{
    BackendPreference, Created, DeliveryFact, DeliveryPage, Execution, ExecutionResult,
    ExecutionState, HistoryPage, HistoryPosition, SendResult, Stopped, Work, WorkTarget,
    WorkspaceSelection,
};
use maka_agent_facts::accounting::{
    Activity, ActivityKind, Group, ModelAttempt, ModelTotals, Origin, Outcome, Pending, Selection,
    ToolScope, ToolSummary, ToolTotals,
};
use maka_agent_facts::configuration::policy::{ChatDefaults, DecisionPolicy};
use maka_agent_facts::configuration::validation::MAX_SAFE_INTEGER;
use maka_agent_facts::durable::{RunId, StepId, Terminal};
use maka_agent_facts::execution::ThinkingLevel;
use maka_agent_ports::session::history::Role;
use maka_agent_state::usage::{UsageActivityCursor, UsageFence, UsageGroupCursor};
use maka_app_client::{Client, Journal, Mutation, Subscription, SubscriptionEvent};
use maka_capabilities::call::{Attachments, immutable_utf8};
use maka_event_log::root::RootNamespaces;
use maka_host_runtime::application::host::Client as HostClient;
use maka_host_runtime::logs::Source as HostLogSource;
use maka_plugin_core::operation::{OperationCleanup, OperationOutcome, OperationReply, Receipt};
use maka_sandbox::Mode as SandboxMode;
use maka_settings_native::contract::{DefaultModel, ModelsPage};
use maka_settings_native::usage::{Page as UsagePage, Report as UsageReport};
use maka_workspace_api::decisions_api::{
    Protocol as DecisionProtocol, Settings as DecisionSettings,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufReader};
#[cfg(not(unix))]
use tokio::process::Child;
use tokio::process::Command;
use uuid::Uuid;

const EVAL_CONNECTION_SLUG: &str = "eval-target";
const UNBOUNDED_STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const TERMINAL_SETTLE_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug)]
pub(crate) struct HostEnvironment {
    pub home: PathBuf,
    pub runtime: PathBuf,
}

impl HostEnvironment {
    fn apply(&self, command: &mut Command) {
        command
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("XDG_CONFIG_HOME", self.runtime.join("config"))
            .env("XDG_DATA_HOME", self.runtime.join("data"))
            .env("XDG_STATE_HOME", self.runtime.join("state"))
            .env("XDG_CACHE_HOME", self.runtime.join("cache"))
            .env("TMPDIR", self.runtime.join("tmp"))
            .env("TMP", self.runtime.join("tmp"))
            .env("TEMP", self.runtime.join("tmp"))
            .env("NO_PROXY", "localhost,127.0.0.1,::1,host.docker.internal")
            .env("no_proxy", "localhost,127.0.0.1,::1,host.docker.internal")
            .env("MAKA_LOCALE", "en");
    }
}

#[derive(Clone)]
pub(crate) struct HostInitSettings {
    pub base_url: Option<String>,
    pub api_key: String,
    pub provider: String,
    pub model_id: String,
    pub sandbox_mode: SandboxMode,
}

impl From<&GuestRunRequest> for HostInitSettings {
    fn from(req: &GuestRunRequest) -> Self {
        Self {
            base_url: req.base_url.clone(),
            api_key: req.api_key.clone(),
            provider: req.provider.clone(),
            model_id: req.model_id.clone(),
            sandbox_mode: req.sandbox_mode,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct DecisionModelConfig {
    pub protocol: DecisionProtocol,
    pub url: String,
    pub model: String,
    pub api_key_env: String,
    pub dynamic_effort: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DecisionModel {
    pub config: DecisionModelConfig,
    pub api_key: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GuestRunRequest {
    instruction: String,
    artifacts_dir: PathBuf,
    #[serde(default)]
    base_url: Option<String>,
    api_key: String,
    provider: String,
    model_id: String,
    #[serde(default)]
    thinking_level: Option<ThinkingLevel>,
    sandbox_mode: SandboxMode,
    #[serde(default)]
    max_steps: Option<NonZeroU32>,
    #[serde(default)]
    decision_model: Option<DecisionModel>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CellToolUsage {
    pub totals: ToolTotals,
    pub by_tool: Vec<ToolSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModelCallRecord {
    pub request_id: String,
    pub origin: Origin,
    pub session_id: Option<String>,
    pub model_id: String,
    pub outcome: Outcome,
    pub started_at: f64,
    pub completed_at: f64,
    pub duration_ms: Option<f64>,
    pub input_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
}

impl From<ModelAttempt> for ModelCallRecord {
    fn from(attempt: ModelAttempt) -> Self {
        let duration_ms = (attempt.outcome != Outcome::Unknown).then(|| attempt.latency_ms());
        Self {
            request_id: attempt.request_id,
            origin: attempt.origin,
            session_id: attempt.session_id,
            model_id: attempt.model_id,
            outcome: attempt.outcome,
            started_at: attempt.started_at,
            completed_at: attempt.completed_at,
            duration_ms,
            input_tokens: attempt.usage.input_tokens,
            cache_read_tokens: attempt.usage.cache_read_tokens,
            cache_write_tokens: attempt.usage.cache_write_tokens,
            output_tokens: attempt.usage.output_tokens,
            reasoning_tokens: attempt.usage.reasoning_tokens,
            cost_usd: attempt.cost_usd,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GuestEvidence {
    pub steps_observed: u32,
    pub execution: Execution,
    pub host_usage: UsageReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_tools: Option<CellToolUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_calls: Option<Vec<ModelCallRecord>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", rename_all_fields = "camelCase")]
pub(crate) enum Metering {
    Complete {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cost_usd: Option<f64>,
    },
    LowerBound,
}

impl Metering {
    pub(crate) fn settle(models: &ModelTotals, incomplete: bool) -> Self {
        if incomplete
            || models.input.missing > 0
            || models.output.missing > 0
            || models.cost.unvalued > models.cost.unpriced
        {
            Self::LowerBound
        } else {
            Self::Complete {
                cost_usd: (models.cost.unvalued == 0).then_some(models.cost.known_usd),
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UsageSettlement {
    pub metering: Metering,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(crate) enum GuestRunResult {
    Completed {
        evidence: Box<GuestEvidence>,
        settlement: UsageSettlement,
    },
    SubjectStopped {
        stop_reason: String,
        evidence: Box<GuestEvidence>,
        settlement: UsageSettlement,
    },
    InfraFailed {
        infra_error: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        evidence: Option<Box<GuestEvidence>>,
    },
}

fn terminal_state(state: &ExecutionState) -> Option<Terminal> {
    match state {
        ExecutionState::Completed => Some(Terminal::Completed),
        ExecutionState::Failed { .. } => Some(Terminal::Failed),
        ExecutionState::Cancelled => Some(Terminal::Cancelled),
        ExecutionState::Admitted | ExecutionState::Running | ExecutionState::Waiting { .. } => None,
    }
}

impl GuestRunResult {
    pub(crate) fn infra_error(message: impl Into<String>) -> Self {
        Self::InfraFailed {
            infra_error: message.into(),
            evidence: None,
        }
    }

    fn into_evidence(self) -> Option<Box<GuestEvidence>> {
        match self {
            Self::Completed { evidence, .. } | Self::SubjectStopped { evidence, .. } => {
                Some(evidence)
            }
            Self::InfraFailed { evidence, .. } => evidence,
        }
    }
}

enum ObservedRun {
    Ended,
    Stopped(String),
}

#[derive(Clone, Copy)]
pub(crate) enum Budget {
    Unbounded,
    Deadline {
        at: tokio::time::Instant,
        budget_ms: NonZeroU64,
    },
}

impl Budget {
    pub(crate) fn from_timeout_ms(timeout_ms: Option<NonZeroU64>) -> Result<Self, String> {
        match timeout_ms {
            Some(budget_ms) => tokio::time::Instant::now()
                .checked_add(Duration::from_millis(budget_ms.get()))
                .map(|at| Self::Deadline { at, budget_ms })
                .ok_or_else(|| format!("timeoutMs ({budget_ms}) overflows runtime clock")),
            None => Ok(Self::Unbounded),
        }
    }

    pub(crate) fn remaining(self, stage: &str) -> Result<Option<Duration>, String> {
        match self {
            Self::Unbounded => Ok(None),
            Self::Deadline { at, budget_ms } => at
                .checked_duration_since(tokio::time::Instant::now())
                .filter(|rem| !rem.is_zero())
                .map(Some)
                .ok_or_else(|| {
                    format!("agent timeout budget ({budget_ms} ms) exhausted before {stage}")
                }),
        }
    }

    pub(crate) fn check(self, stage: &str) -> Result<(), String> {
        self.remaining(stage).map(|_| ())
    }

    pub(crate) async fn run<T>(
        self,
        stage: &str,
        fut: impl std::future::Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        match self {
            Self::Unbounded => fut.await,
            Self::Deadline { budget_ms, .. } => {
                let rem = self
                    .remaining(stage)?
                    .expect("deadline produces remaining duration");
                tokio::time::timeout(rem, fut).await.map_err(|_| {
                    format!("agent timeout budget ({budget_ms} ms) exhausted during {stage}")
                })?
            }
        }
    }

    async fn run_startup_within<T>(
        self,
        stage: &str,
        unbounded_timeout: Duration,
        unbounded_timeout_error: &str,
        fut: impl std::future::Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        match self {
            Self::Unbounded => tokio::time::timeout(unbounded_timeout, fut)
                .await
                .map_err(|_| unbounded_timeout_error.to_owned())?,
            Self::Deadline { .. } => self.run(stage, fut).await,
        }
    }

    pub(crate) async fn run_startup<T>(
        self,
        stage: &str,
        unbounded_timeout_error: &str,
        fut: impl std::future::Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        self.run_startup_within(
            stage,
            UNBOUNDED_STARTUP_TIMEOUT,
            unbounded_timeout_error,
            fut,
        )
        .await
    }

    async fn sleep(self) -> NonZeroU64 {
        match self {
            Self::Unbounded => std::future::pending().await,
            Self::Deadline { at, budget_ms } => {
                tokio::time::sleep_until(at).await;
                budget_ms
            }
        }
    }
}

fn merge_teardown(
    inner: Result<GuestRunResult, String>,
    stage: &str,
    teardown: Result<(), String>,
) -> Result<GuestRunResult, String> {
    match teardown {
        Ok(()) => inner,
        Err(err) => merge_failure(inner, format!("{stage} failed: {err}")),
    }
}

fn merge_failure(
    inner: Result<GuestRunResult, String>,
    detail: String,
) -> Result<GuestRunResult, String> {
    match inner {
        Err(err) => Err(format!("{err}; {detail}")),
        Ok(GuestRunResult::InfraFailed {
            infra_error,
            evidence,
        }) => Ok(GuestRunResult::InfraFailed {
            infra_error: format!("{infra_error}; {detail}"),
            evidence,
        }),
        Ok(res) => Ok(GuestRunResult::InfraFailed {
            infra_error: detail,
            evidence: res.into_evidence(),
        }),
    }
}

pub(crate) async fn run_from_files(
    request_file: &Path,
    result_file: &Path,
    timeout_ms: Option<NonZeroU64>,
) -> Result<(), String> {
    let raw = tokio::fs::read_to_string(request_file)
        .await
        .map_err(|e| format!("failed to read {}: {e}", request_file.display()))?;
    // Delete the request file immediately so the container workspace cannot inspect the API key.
    let result = match tokio::fs::remove_file(request_file).await {
        Ok(()) => match serde_json::from_str::<GuestRunRequest>(&raw) {
            Ok(request) => execute(request, timeout_ms)
                .await
                .unwrap_or_else(GuestRunResult::infra_error),
            Err(e) => GuestRunResult::infra_error(format!(
                "invalid guest request JSON {}: {e}",
                request_file.display()
            )),
        },
        Err(e) => GuestRunResult::infra_error(format!(
            "failed to remove secret request file {}: {e}",
            request_file.display()
        )),
    };

    if let Some(parent) = result_file.parent().filter(|p| !p.as_os_str().is_empty()) {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let encoded = serde_json::to_string_pretty(&result)
        .map_err(|e| format!("failed to serialize guest result: {e}"))?;
    tokio::fs::write(result_file, format!("{encoded}\n"))
        .await
        .map_err(|e| format!("failed to write {}: {e}", result_file.display()))?;

    if let GuestRunResult::InfraFailed { infra_error, .. } = result {
        return Err(infra_error);
    }
    Ok(())
}

async fn execute(
    req: GuestRunRequest,
    timeout_ms: Option<NonZeroU64>,
) -> Result<GuestRunResult, String> {
    let budget = Budget::from_timeout_ms(timeout_ms)?;
    let workspace_dir = std::env::current_dir()
        .map_err(|e| format!("failed to resolve current working directory: {e}"))?;
    let canonical_workspace = tokio::fs::canonicalize(&workspace_dir).await.map_err(|e| {
        format!(
            "failed to canonicalize workspace {}: {e}",
            workspace_dir.display()
        )
    })?;
    let canonical_workspace_str = canonical_workspace.to_string_lossy().into_owned();
    tokio::fs::create_dir_all(&req.artifacts_dir)
        .await
        .map_err(|e| {
            format!(
                "failed to create artifacts dir {}: {e}",
                req.artifacts_dir.display()
            )
        })?;

    let run_dir = std::env::temp_dir().join(format!("maka-eval-host-{}", Uuid::new_v4()));
    tokio::fs::create_dir_all(&run_dir)
        .await
        .map_err(|e| format!("failed to create temp run dir: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&run_dir, std::fs::Permissions::from_mode(0o700))
            .await
            .map_err(|e| format!("failed to chmod temp run dir: {e}"))?;
    }
    let state_root = run_dir.join("root");
    let journal_path = run_dir.join("journal.sqlite");
    tokio::fs::create_dir_all(&state_root)
        .await
        .map_err(|e| format!("failed to create state root dir: {e}"))?;

    let maka_bin = resolve_maka_binary();
    let command_path = prepend_binary_dir_to_path(&maka_bin)?;

    let result = async {
        let log_source = init_host(
            &maka_bin,
            &command_path,
            &state_root,
            &HostInitSettings::from(&req),
            None,
            budget,
        )
        .await?;
        let (inner, include_excerpt) = match spawn_host_serve(
            &maka_bin,
            &command_path,
            &state_root,
            &req.artifacts_dir,
            None,
            budget,
        )
        .await
        {
            Err(error) => (Err(error), true),
            Ok(mut host_proc) => {
                let inner = run_session(
                    &req,
                    &canonical_workspace_str,
                    &journal_path,
                    &host_proc,
                    budget,
                )
                .await;
                if matches!(inner, Ok(GuestRunResult::Completed { .. })) {
                    host_proc.detach();
                    return inner;
                }
                let shutdown = host_proc.shutdown().await;
                let include_excerpt = shutdown.is_err();
                (
                    merge_teardown(inner, "host shutdown", shutdown),
                    include_excerpt,
                )
            }
        };
        if matches!(inner, Err(_) | Ok(GuestRunResult::InfraFailed { .. }))
            && let Some(detail) =
                host_diagnostics(&log_source, &req.artifacts_dir, include_excerpt).await
        {
            return merge_failure(inner, detail);
        }
        inner
    }
    .await;

    if !matches!(result, Ok(GuestRunResult::Completed { .. })) {
        let _ = tokio::fs::remove_dir_all(&run_dir).await;
    }
    result
}

pub(crate) async fn connect_host_client(
    host_proc: &HostServerProcess,
    journal_path: &Path,
    budget: Budget,
) -> Result<Client, String> {
    let host_client = budget
        .run_startup(
            "host readiness",
            "timed out waiting for Host readiness",
            async {
                let mut host_client = HostClient::connect(
                    Path::new(&host_proc.socket_path),
                    Some(host_proc.host_epoch),
                )
                .await
                .map_err(|e| {
                    format!(
                        "failed to connect to maka host socket {}: {e}",
                        host_proc.socket_path
                    )
                })?;

                loop {
                    if let Some(error) = host_client.catalogue().startup_error() {
                        return Err(format!("Host startup: {error:?}"));
                    }
                    let mut registered = true;
                    for endpoint in ["agent", "settings", "receipts"] {
                        registered &= host_client
                            .catalogue()
                            .describe(endpoint)
                            .map_err(|e| format!("describe {endpoint} failed: {e}"))?
                            .registration_epoch
                            .is_some();
                    }
                    if registered {
                        return Ok(host_client);
                    }
                    host_client
                        .refresh()
                        .await
                        .map_err(|e| format!("Host refresh failed: {e}"))?;
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            },
        )
        .await?;

    let journal = Journal::open(journal_path)
        .await
        .map_err(|e| format!("failed to open client journal: {e}"))?;
    Client::new(host_client, journal, "receipts".into())
        .map_err(|e| format!("failed to create maka app client: {e}"))
}

pub(crate) async fn configure_decision_model(
    client: &Client,
    DecisionModel { config, api_key }: &DecisionModel,
) -> Result<(), String> {
    let settings = DecisionSettings {
        protocol: config.protocol,
        enabled: true,
        url: config.url.clone(),
        model: config.model.clone(),
        ..DecisionSettings::default()
    };
    commit_setting(
        client,
        "decisions_api",
        "save",
        json!({ "revision": null, "settings": settings }),
        Attachments::new(),
    )
    .await?;
    commit_setting(
        client,
        "decisions_api",
        "credential",
        json!({
            "url": config.url,
            "revision": null,
            "target": { "kind": "api_key" },
            "change": "replace",
        }),
        Attachments::from([(
            "secret".into(),
            immutable_utf8("secret".into(), api_key.clone()),
        )]),
    )
    .await?;

    let preferences: Value =
        query_typed(client, "settings", "assistantPreferences", json!({})).await?;
    let policy = DecisionPolicy {
        recommend_tools: false,
        recommend_skills: false,
        computer_risk: false,
        dynamic_effort: config.dynamic_effort,
    };
    commit_setting(
        client,
        "settings",
        "updateAssistantPreferences",
        json!({
            "expectedRevision": preferences["revision"],
            "mutation": { "kind": "decisions", "value": policy },
        }),
        Attachments::new(),
    )
    .await
}

async fn commit_setting(
    client: &Client,
    endpoint: &str,
    method: &str,
    input: Value,
    resources: Attachments,
) -> Result<(), String> {
    let label = format!("{endpoint}.{method}");
    let mutation = client
        .settings_mutation(Uuid::new_v4(), endpoint, method, input, resources)
        .await
        .map_err(|e| format!("{label} open failed: {e}"))?;
    let reply = commit_value(&label, mutation).await?;
    match reply["kind"].as_str() {
        Some("updated" | "committed") => Ok(()),
        _ => Err(format!("{label} was not applied: {reply}")),
    }
}

async fn run_session(
    req: &GuestRunRequest,
    canonical_workspace_str: &str,
    journal_path: &Path,
    host_proc: &HostServerProcess,
    budget: Budget,
) -> Result<GuestRunResult, String> {
    let client = connect_host_client(host_proc, journal_path, budget).await?;
    let outcome = run_session_with_client(req, canonical_workspace_str, &client, budget).await;
    let close_res = client.close().await.map_err(|e| e.to_string());
    merge_teardown(outcome, "client close", close_res)
}

async fn run_session_with_client(
    req: &GuestRunRequest,
    canonical_workspace_str: &str,
    client: &Client,
    budget: Budget,
) -> Result<GuestRunResult, String> {
    let (session_id, watch) = budget
        .run("session setup", async {
            if let Some(decision_model) = &req.decision_model {
                configure_decision_model(client, decision_model).await?;
            }
            let backend = resolve_backend(client, req).await?;

            let created: Created = commit_typed(
                "agent.create",
                client
                    .control(
                        Uuid::new_v4(),
                        "create",
                        json!({
                            "title": "Eval Task",
                            "automaticTitle": false,
                            "labels": [],
                            "backend": backend,
                            "workspace": WorkspaceSelection::Directory {
                                path: canonical_workspace_str.to_owned(),
                            },
                            "tools": Value::Null,
                        }),
                    )
                    .await
                    .map_err(|e| format!("create control open failed: {e}"))?,
            )
            .await?;

            let session_id = match created {
                Created::Created { session } => session.id,
                Created::Rejected { reason } => {
                    return Err(format!(
                        "session creation rejected: {}",
                        serde_json::to_string(&reason).unwrap_or_default()
                    ));
                }
            };

            let watch = client
                .subscribe(
                    "agent",
                    "watch",
                    json!({ "sessionId": session_id, "after": 0 }),
                )
                .await
                .map_err(|e| format!("subscribe watch failed: {e}"))?;

            Ok((session_id, watch))
        })
        .await?;

    let run_outcome = async {
        let send_result = budget
            .run("agent.send", async {
                let send = client
                    .mutation(
                        Uuid::new_v4(),
                        "agent",
                        "send",
                        json!({
                            "sessionId": session_id,
                            "delivery": "steer",
                            "message": req.instruction,
                            "attachments": [],
                        }),
                        Attachments::new(),
                        Some(session_id.clone()),
                        Value::Null,
                    )
                    .await
                    .map_err(|e| format!("agent.send open failed: {e}"))?;
                commit_typed::<SendResult>("agent.send", send).await
            })
            .await?;
        let run_id = match send_result {
            SendResult::Started { run_id, .. } => run_id,
            SendResult::Queued { message_id, .. } => {
                resolve_queued_run_id(client, &session_id, &message_id, budget).await?
            }
            SendResult::Rejected { reason, .. } => {
                return Err(format!(
                    "agent.send rejected: {}",
                    serde_json::to_string(&reason).unwrap_or_default()
                ));
            }
            SendResult::Posted { .. } => {
                return Err("agent.send did not target an owned agent session".into());
            }
        };

        let (observed, mut step_ids) =
            observe_run(client, &watch, &session_id, run_id, req, budget).await?;

        let (execution, terminal) = fetch_terminal_execution(client, &session_id, run_id).await?;

        let (transcript, failure_diagnostic) = export_history(client, &session_id, run_id).await?;
        let transcript_file = req.artifacts_dir.join("transcript.json");
        let transcript_json = serde_json::to_string_pretty(&transcript)
            .map_err(|e| format!("failed to serialize transcript: {e}"))?;
        tokio::fs::write(&transcript_file, format!("{transcript_json}\n"))
            .await
            .map_err(|e| format!("failed to write transcript: {e}"))?;

        let is_completed = matches!(
            (&terminal, &observed),
            (Terminal::Completed, ObservedRun::Ended)
        );
        let settle_timeout = if is_completed {
            Duration::from_secs(5)
        } else {
            Duration::from_millis(250)
        };
        let host_usage = query_settled_usage_summary(client, settle_timeout).await?;
        let cell_tools = query_cell_tool_usage(client, &host_usage.through).await?;
        let (missing_success_usage, model_calls) =
            collect_model_usage_attempts(client, run_id, &host_usage.through, &mut step_ids)
                .await?;

        let evidence = Box::new(GuestEvidence {
            steps_observed: u32::try_from(step_ids.len()).unwrap_or(u32::MAX),
            execution,
            host_usage,
            cell_tools: Some(cell_tools),
            model_calls: Some(model_calls),
        });
        let outcome = match (terminal, observed) {
            (Terminal::Failed, _) => {
                let reason = match &evidence.execution.state {
                    ExecutionState::Failed { reason } => reason.as_ref(),
                    _ => None,
                };
                let detail = failure_diagnostic
                    .or_else(|| reason.and_then(|r| serde_json::to_string(r).ok()))
                    .unwrap_or_else(|| "unknown failure".into());
                Err(format!("execution failed: {detail}"))
            }
            (Terminal::Cancelled, ObservedRun::Ended) => {
                Err("execution cancelled unexpectedly".into())
            }
            (Terminal::Completed, ObservedRun::Ended) => Ok(None),
            (Terminal::Completed | Terminal::Cancelled, ObservedRun::Stopped(stop_reason)) => {
                Ok(Some(stop_reason))
            }
        };
        match outcome {
            Err(infra_error) => Ok(GuestRunResult::InfraFailed {
                infra_error,
                evidence: Some(evidence),
            }),
            Ok(stop_reason) => match settle_usage(
                &evidence.host_usage.summary.models,
                &evidence.host_usage.summary.pending,
                missing_success_usage,
                stop_reason.is_none(),
            ) {
                Err(infra_error) => Ok(GuestRunResult::InfraFailed {
                    infra_error,
                    evidence: Some(evidence),
                }),
                Ok(settlement) => match stop_reason {
                    None => Ok(GuestRunResult::Completed {
                        evidence,
                        settlement,
                    }),
                    Some(stop_reason) => Ok(GuestRunResult::SubjectStopped {
                        stop_reason,
                        evidence,
                        settlement,
                    }),
                },
            },
        }
    }
    .await;

    let close_watch = watch.close().await.map_err(|e| e.to_string());
    merge_teardown(run_outcome, "watch close", close_watch)
}

fn delivery_fact_step_id(fact: &DeliveryFact) -> Option<StepId> {
    match fact {
        DeliveryFact::ExecutorMessageStarted { step_id, .. }
        | DeliveryFact::StepEnded { step_id, .. }
        | DeliveryFact::TransportFallback { step_id, .. }
        | DeliveryFact::PartCommitted { step_id, .. }
        | DeliveryFact::Delta { step_id, .. }
        | DeliveryFact::ToolInputReady { step_id, .. } => Some(*step_id),
        _ => None,
    }
}

async fn observe_run(
    client: &Client,
    watch: &Subscription,
    session_id: &str,
    run_id: RunId,
    req: &GuestRunRequest,
    budget: Budget,
) -> Result<(ObservedRun, BTreeSet<StepId>), String> {
    let mut step_ids = BTreeSet::<StepId>::new();
    let mut stop_reason: Option<String> = None;
    let mut settle_deadline: Option<tokio::time::Instant> = None;

    loop {
        // Pin `watch.next()` so firing `budget.sleep()` does not drop an in-flight pull.
        let next_fut = watch.next();
        tokio::pin!(next_fut);
        let next_ev = loop {
            if let Some(deadline) = settle_deadline {
                tokio::select! {
                    biased;
                    () = tokio::time::sleep_until(deadline) => {
                        let last_state = query_execution(client, session_id, run_id)
                            .await
                            .ok()
                            .flatten()
                            .and_then(|e| serde_json::to_string(&e.state).ok());
                        return Err(format!(
                            "timed out after {}s waiting for terminal execution state (last_state={})",
                            TERMINAL_SETTLE_TIMEOUT.as_secs(),
                            last_state.as_deref().unwrap_or("missing")
                        ));
                    }
                    res = &mut next_fut => break res,
                }
            } else {
                tokio::select! {
                    biased;
                    ms = budget.sleep() => {
                        stop_reason = Some(
                            stop_with_reason(
                                client,
                                session_id,
                                run_id,
                                format!("execution timed out after {ms} ms"),
                            )
                            .await,
                        );
                        settle_deadline =
                            Some(tokio::time::Instant::now() + TERMINAL_SETTLE_TIMEOUT);
                    }
                    res = &mut next_fut => break res,
                }
            }
        };

        match next_ev {
            Ok(Some(SubscriptionEvent::Item(raw))) => {
                let page: DeliveryPage = serde_json::from_value(raw)
                    .map_err(|e| format!("watch page decode failed: {e}"))?;
                if let Some(reason) = stop_reason.as_ref() {
                    if let DeliveryPage::Events { events, .. } = page
                        && events.iter().any(|ev| {
                            ev.run_id == run_id && matches!(ev.fact, DeliveryFact::Ended { .. })
                        })
                    {
                        return Ok((ObservedRun::Stopped(reason.clone()), step_ids));
                    }
                    continue;
                }
                match page {
                    DeliveryPage::Interactions { pending } if !pending.entries.is_empty() => {
                        let request_ids: Vec<&str> = pending
                            .entries
                            .iter()
                            .map(|entry| entry.request_id.as_str())
                            .collect();
                        stop_reason = Some(
                            stop_with_reason(
                                client,
                                session_id,
                                run_id,
                                format!(
                                    "execution blocked by pending interaction(s): {request_ids:?}"
                                ),
                            )
                            .await,
                        );
                        settle_deadline =
                            Some(tokio::time::Instant::now() + TERMINAL_SETTLE_TIMEOUT);
                    }
                    DeliveryPage::Events { events, .. } => {
                        let mut ended = false;
                        for ev in events {
                            if ev.run_id != run_id {
                                continue;
                            }
                            if matches!(ev.fact, DeliveryFact::Ended { .. }) {
                                ended = true;
                                break;
                            }
                            if stop_reason.is_none()
                                && let Some(step_id) = delivery_fact_step_id(&ev.fact)
                                && !step_ids.contains(&step_id)
                            {
                                if let Some(max_steps) = req.max_steps
                                    && step_ids.len() >= max_steps.get() as usize
                                {
                                    stop_reason = Some(
                                        stop_with_reason(
                                            client,
                                            session_id,
                                            run_id,
                                            format!("exceeded maxSteps ({max_steps})"),
                                        )
                                        .await,
                                    );
                                    settle_deadline =
                                        Some(tokio::time::Instant::now() + TERMINAL_SETTLE_TIMEOUT);
                                } else {
                                    step_ids.insert(step_id);
                                }
                            }
                        }
                        if ended {
                            let observed = match stop_reason {
                                Some(reason) => ObservedRun::Stopped(reason),
                                None => ObservedRun::Ended,
                            };
                            return Ok((observed, step_ids));
                        }
                    }
                    _ => {}
                }
            }
            Ok(Some(_)) | Ok(None) => {
                return Err(if stop_reason.is_some() {
                    "watch stream closed while waiting for terminal execution state"
                } else {
                    "watch stream closed before run settled"
                }
                .into());
            }
            Err(e) => {
                return Err(if stop_reason.is_some() {
                    format!("watch stream error while waiting for terminal execution state: {e}")
                } else {
                    format!("watch stream error: {e}")
                });
            }
        }
    }
}

async fn resolve_queued_run_id(
    client: &Client,
    session_id: &str,
    message_id: &str,
    budget: Budget,
) -> Result<RunId, String> {
    let input = json!({
        "sessionId": session_id,
        "target": WorkTarget::Message { message_id: message_id.to_owned() },
        "cursor": Value::Null,
    });
    let mut poll = tokio::time::interval(Duration::from_millis(25));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            ms = budget.sleep() => {
                return Err(format!(
                    "queued message '{message_id}' did not start execution before timeout ({ms} ms)"
                ));
            }
            _ = poll.tick() => {
                match query_typed::<Work>(client, "agent", "work", input.clone()).await? {
                    Work::Delivered { execution, .. } => return Ok(execution.run_id),
                    Work::Pending => {}
                    other => {
                        let encoded = serde_json::to_string(&other).unwrap_or_default();
                        return Err(format!("queued send ended before execution: {encoded}"));
                    }
                }
            }
        }
    }
}

async fn resolve_backend(
    client: &Client,
    req: &GuestRunRequest,
) -> Result<BackendPreference, String> {
    let page: ModelsPage =
        query_typed(client, "settings", "models", json!({ "kind": "start" })).await?;
    let ModelsPage::Ready { default_model, .. } = page else {
        return Err("settings.models changed during host startup".into());
    };
    let DefaultModel::Ready { choice, .. } = *default_model else {
        return Err(format!(
            "default target '{EVAL_CONNECTION_SLUG}/{}' is unavailable after host init",
            req.model_id
        ));
    };
    if choice.selection.model_id != req.model_id {
        return Err(format!(
            "resolved default model '{}' does not match requested '{}'",
            choice.selection.model_id, req.model_id
        ));
    }
    Ok(BackendPreference::model(
        choice.selection,
        req.thinking_level,
    ))
}

async fn query_execution(
    client: &Client,
    session_id: &str,
    run_id: RunId,
) -> Result<Option<Execution>, String> {
    match query_typed(
        client,
        "agent",
        "execution",
        json!({ "sessionId": session_id, "runId": run_id }),
    )
    .await?
    {
        ExecutionResult::Found { execution } => Ok(Some(execution)),
        ExecutionResult::Missing => Ok(None),
    }
}

async fn fetch_terminal_execution(
    client: &Client,
    session_id: &str,
    run_id: RunId,
) -> Result<(Execution, Terminal), String> {
    let execution = query_execution(client, session_id, run_id)
        .await?
        .ok_or_else(|| "execution missing after terminal watch event".to_owned())?;
    let terminal = terminal_state(&execution.state).ok_or_else(|| {
        let encoded = serde_json::to_string(&execution.state).unwrap_or_else(|_| "unknown".into());
        format!("execution remained non-terminal after Ended event: {encoded}")
    })?;
    Ok((execution, terminal))
}

pub(crate) async fn query_settled_usage_summary(
    client: &Client,
    settle_timeout: Duration,
) -> Result<UsageReport, String> {
    let deadline = tokio::time::Instant::now() + settle_timeout;
    let mut poll = tokio::time::interval(Duration::from_millis(50));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut report = loop {
        let report =
            query_usage_summary_page(client, Group::ByTool, ToolScope::Provider, None, None)
                .await?;
        if (report.summary.pending.models == 0 && report.summary.pending.tools == 0)
            || tokio::time::Instant::now() >= deadline
        {
            break report;
        }
        poll.tick().await;
    };
    drain_usage_by_tool_pages(client, &mut report, ToolScope::Provider).await?;
    let mut cursor = None;
    loop {
        let page = query_usage_summary_page(
            client,
            Group::ByModel,
            ToolScope::Provider,
            Some(&report.through),
            cursor,
        )
        .await?;
        if page.summary.by_model.is_empty() && page.next_cursor.is_some() {
            return Err(
                "settings.usageSummary returned empty byModel page before terminal cursor".into(),
            );
        }
        report.summary.by_model.extend(page.summary.by_model);
        let Some(next_cursor) = page.next_cursor else {
            break;
        };
        cursor = Some(next_cursor);
    }
    Ok(report)
}

async fn query_cell_tool_usage(
    client: &Client,
    through_fence: &UsageFence,
) -> Result<CellToolUsage, String> {
    let mut report = query_usage_summary_page(
        client,
        Group::ByTool,
        ToolScope::Cell,
        Some(through_fence),
        None,
    )
    .await?;
    drain_usage_by_tool_pages(client, &mut report, ToolScope::Cell).await?;
    Ok(CellToolUsage {
        totals: report.summary.tools,
        by_tool: report.summary.by_tool,
    })
}

async fn drain_usage_by_tool_pages(
    client: &Client,
    report: &mut UsageReport,
    tool_scope: ToolScope,
) -> Result<(), String> {
    while let Some(cursor) = report.next_cursor.take() {
        let next_page = query_usage_summary_page(
            client,
            Group::ByTool,
            tool_scope,
            Some(&report.through),
            Some(cursor),
        )
        .await?;
        if next_page.summary.by_tool.is_empty() {
            return Err(
                "settings.usageSummary returned empty byTool page before terminal cursor".into(),
            );
        }
        report.summary.by_tool.extend(next_page.summary.by_tool);
        report.next_cursor = next_page.next_cursor;
    }
    Ok(())
}

async fn query_usage_summary_page(
    client: &Client,
    group: Group,
    tool_scope: ToolScope,
    through: Option<&UsageFence>,
    cursor: Option<UsageGroupCursor>,
) -> Result<UsageReport, String> {
    query_typed(
        client,
        "settings",
        "usageSummary",
        json!({
            "range": {
                "from": 0.0,
                "to": MAX_SAFE_INTEGER as f64,
                "sessionId": Value::Null,
                "through": through,
            },
            "group": group,
            "toolScope": tool_scope,
            "cursor": cursor,
        }),
    )
    .await
}

async fn collect_model_usage_attempts(
    client: &Client,
    run_id: RunId,
    through_fence: &UsageFence,
    step_ids: &mut BTreeSet<StepId>,
) -> Result<((u64, u64), Vec<ModelCallRecord>), String> {
    let mut cursor: Option<UsageActivityCursor> = None;
    let mut input_missing = 0u64;
    let mut output_missing = 0u64;
    let mut calls = Vec::new();
    loop {
        let page: UsagePage = query_typed(
            client,
            "settings",
            "usage",
            json!({
                "range": {
                    "from": 0.0,
                    "to": MAX_SAFE_INTEGER as f64,
                    "sessionId": Value::Null,
                    "through": through_fence,
                },
                "selection": Selection {
                    kind: Some(ActivityKind::Model),
                    status: None,
                    search: String::new(),
                },
                "cursor": cursor,
            }),
        )
        .await?;
        if page.next_cursor.is_some() && page.attempts.is_empty() {
            return Err("settings.usage returned empty page before terminal cursor".into());
        }
        for item in page.attempts {
            let Activity::Model(attempt) = item else {
                continue;
            };
            if attempt.outcome == Outcome::Success {
                if attempt.usage.input_tokens.is_none() {
                    input_missing += 1;
                }
                if attempt.usage.output_tokens.is_none() {
                    output_missing += 1;
                }
                if let Origin::Agent {
                    execution, link, ..
                } = &attempt.origin
                    && execution.run_id == run_id
                {
                    step_ids.insert(link.step);
                }
            }
            calls.push((attempt.admission_sequence, ModelCallRecord::from(attempt)));
        }
        if page.next_cursor.is_none() {
            break;
        }
        cursor = page.next_cursor;
    }

    let is_auxiliary = |call: &ModelCallRecord| matches!(call.origin, Origin::Auxiliary { .. });
    calls.sort_by(|(sequence_a, a), (sequence_b, b)| {
        a.started_at
            .total_cmp(&b.started_at)
            .then_with(|| is_auxiliary(a).cmp(&is_auxiliary(b)))
            .then_with(|| sequence_a.cmp(sequence_b))
            .then_with(|| a.request_id.cmp(&b.request_id))
    });
    Ok((
        (input_missing, output_missing),
        calls.into_iter().map(|(_, call)| call).collect(),
    ))
}

fn settle_usage(
    models: &ModelTotals,
    pending: &Pending,
    (input_missing, output_missing): (u64, u64),
    is_completed: bool,
) -> Result<UsageSettlement, String> {
    if is_completed {
        if pending.models != 0 || pending.tools != 0 {
            return Err(format!(
                "incomplete host usage accounting: pending_models={}, pending_tools={}",
                pending.models, pending.tools
            ));
        }
        if models.success == 0 {
            return Err(
                "incomplete host usage accounting: completed run recorded 0 successful model calls"
                    .into(),
            );
        }
    }

    if input_missing != 0 || output_missing != 0 {
        return Err(format!(
            "incomplete token usage on successful model call(s) ({} total): input_missing={input_missing}, output_missing={output_missing}",
            models.success
        ));
    }

    let settled_all = pending.models == 0 && models.aborted == 0 && models.unknown == 0;
    Ok(UsageSettlement {
        metering: Metering::settle(models, !settled_all),
        input_tokens: (settled_all && models.input.missing == 0).then_some(models.input.known),
        cache_tokens: (settled_all && models.cache_read.missing == 0)
            .then_some(models.cache_read.known),
        output_tokens: (settled_all && models.output.missing == 0).then_some(models.output.known),
    })
}

async fn stop_with_reason(
    client: &Client,
    session_id: &str,
    run_id: RunId,
    reason: String,
) -> String {
    match client
        .control(
            Uuid::new_v4(),
            "stop",
            json!({ "sessionId": session_id, "runId": run_id }),
        )
        .await
    {
        Ok(mutation) => match commit_typed::<Stopped>("agent.stop", mutation).await {
            Ok(_) => reason,
            Err(err) => format!("{reason}; stop failed: {err}"),
        },
        Err(err) => format!("{reason}; stop control open failed: {err}"),
    }
}

fn latest_failure_diagnostic(pages: &[HistoryPage], run_id: RunId) -> Option<String> {
    pages.iter().rev().find_map(|page| {
        let HistoryPage::Ready { chunks, .. } = page else {
            return None;
        };
        chunks.iter().rev().find_map(|chunk| {
            (chunk.role == Role::Failure && chunk.run_id == Some(run_id))
                .then_some(chunk.text.trim())
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        })
    })
}

async fn export_history(
    client: &Client,
    session_id: &str,
    run_id: RunId,
) -> Result<(Value, Option<String>), String> {
    let mut through = None;
    let mut position = HistoryPosition::Start;
    let mut pages = Vec::<HistoryPage>::new();
    loop {
        let page: HistoryPage = query_typed(
            client,
            "agent",
            "history",
            json!({
                "sessionId": session_id,
                "through": through,
                "position": position,
                "includeThinking": true,
            }),
        )
        .await?;
        let HistoryPage::Ready {
            through: page_through,
            after,
            ..
        } = &page
        else {
            return Err("unexpected room history page for agent session".into());
        };
        through = *page_through;
        let next_after = after.clone();
        pages.push(page);
        let Some(cursor) = next_after else {
            let failure_diagnostic = latest_failure_diagnostic(&pages, run_id);
            return Ok((
                json!({
                    "sessionId": session_id,
                    "through": through,
                    "pages": pages,
                }),
                failure_diagnostic,
            ));
        };
        position = HistoryPosition::After { cursor };
    }
}

pub(crate) async fn query_typed<T: DeserializeOwned>(
    client: &Client,
    endpoint: &str,
    method: &str,
    input: Value,
) -> Result<T, String> {
    let raw = client
        .query(endpoint, method, input)
        .await
        .map_err(|e| format!("{endpoint}.{method} query failed: {e}"))?;
    serde_json::from_value(raw)
        .map_err(|e| format!("{endpoint}.{method} response decode failed: {e}"))
}

pub(crate) async fn commit_typed<T: DeserializeOwned>(
    label: &str,
    mutation: Mutation,
) -> Result<T, String> {
    let raw = commit_value(label, mutation).await?;
    serde_json::from_value(raw).map_err(|e| format!("{label} receipt decode failed: {e}"))
}

pub(crate) async fn commit_value(label: &str, mutation: Mutation) -> Result<Value, String> {
    mutation
        .prepare()
        .await
        .map_err(|e| format!("{label} prepare failed: {e}"))?;
    let reply = mutation
        .confirm()
        .await
        .map_err(|e| format!("{label} confirm failed: {e}"))?;
    returned(reply)
}

fn returned(reply: OperationReply) -> Result<Value, String> {
    match reply.receipt {
        Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: maka_plugin_core::operation::OperationResult::Success { value },
                },
            cleanup: OperationCleanup::Confirmed,
        } => Ok(value),
        Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: maka_plugin_core::operation::OperationResult::Failure { diagnostic },
                },
            cleanup: OperationCleanup::Confirmed,
        } => Err(diagnostic),
        Receipt::Recorded {
            outcome: OperationOutcome::NotExecuted { .. },
            cleanup: OperationCleanup::Confirmed,
        } => Err("mutation was prevented before execution".into()),
        other => Err(format!(
            "mutation did not return a confirmed outcome: {}",
            serde_json::to_string(&other).unwrap_or_default()
        )),
    }
}

pub(crate) fn resolve_maka_binary() -> PathBuf {
    let name = format!("maka{}", std::env::consts::EXE_SUFFIX);
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(&name);
        if sibling.is_file() {
            return sibling;
        }
    }
    PathBuf::from(name)
}

pub(crate) fn prepend_binary_dir_to_path(bin: &Path) -> Result<OsString, String> {
    let existing = std::env::var_os("PATH");
    let Some(dir) = bin.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Ok(existing.unwrap_or_default());
    };
    crate::harbor::prepend_search_path(dir, existing.as_deref())
}

fn build_init_settings(settings: &HostInitSettings) -> Value {
    let mut connection = json!({
        "slug": EVAL_CONNECTION_SLUG,
        "name": "Eval Target",
        "provider": settings.provider,
        "apiKey": settings.api_key,
        "enabled": true,
        "enabledModelIds": [settings.model_id],
    });
    if let Some(base_url) = settings
        .base_url
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        connection["configuration"] = json!({ "baseUrl": base_url });
    }
    json!({
        "chatDefaults": ChatDefaults {
            sandbox_mode: settings.sandbox_mode,
        },
        "connections": [connection],
        "defaultTarget": {
            "slug": EVAL_CONNECTION_SLUG,
            "modelId": settings.model_id,
        }
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostInitOutput {
    root_id: String,
}

pub(crate) async fn init_host(
    maka_bin: &Path,
    command_path: &OsStr,
    state_root: &Path,
    settings: &HostInitSettings,
    host_env: Option<&HostEnvironment>,
    budget: Budget,
) -> Result<HostLogSource, String> {
    let rem = budget.remaining("host init")?;
    // Bounded by `maka --timeout-ms` CLI range (1..=600_000).
    let init_timeout_ms = rem.map_or(UNBOUNDED_STARTUP_TIMEOUT.as_millis() as u64, |d| {
        d.as_millis().clamp(1, 600_000) as u64
    });
    let init_timeout_arg = init_timeout_ms.to_string();
    let settings = build_init_settings(settings);
    let payload = serde_json::to_vec(&settings).map_err(|e| e.to_string())?;

    let run_init = async {
        let mut command = Command::new(maka_bin);
        command
            .args([
                "host",
                "init",
                "--settings-stdin",
                "--timeout-ms",
                &init_timeout_arg,
                "--root",
            ])
            .arg(state_root)
            .env("PATH", command_path)
            .env("NO_PROXY", "localhost,127.0.0.1,::1,host.docker.internal")
            .env("no_proxy", "localhost,127.0.0.1,::1,host.docker.internal")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(host_env) = host_env {
            host_env.apply(&mut command);
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("failed to spawn {}: {e}", maka_bin.display()))?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(&payload)
                .await
                .map_err(|e| format!("failed writing init settings stdin: {e}"))?;
            stdin
                .shutdown()
                .await
                .map_err(|e| format!("failed closing init settings stdin: {e}"))?;
        }

        let output = child
            .wait_with_output()
            .await
            .map_err(|e| format!("failed waiting for maka host init: {e}"))?;
        if !output.status.success() {
            return Err(format!(
                "maka host init failed ({}): {}",
                format_exit_status(output.status),
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        let parsed: HostInitOutput = serde_json::from_slice(&output.stdout)
            .map_err(|e| format!("maka host init returned invalid output: {e}"))?;
        let root_id = parsed.root_id;
        tokio::task::spawn_blocking(move || {
            let namespaces = RootNamespaces::for_current_account()
                .map_err(|e| format!("failed resolving Host Root namespaces: {e}"))?;
            HostLogSource::for_root(&root_id, &namespaces)
                .map_err(|e| format!("invalid rootId from maka host init: {e}"))
        })
        .await
        .map_err(|e| format!("host log source resolution failed: {e}"))?
    };

    match (budget, rem) {
        (Budget::Deadline { budget_ms, .. }, Some(rem)) => {
            tokio::time::timeout(rem, run_init).await.map_err(|_| {
                format!("agent timeout budget ({budget_ms} ms) exhausted during host init")
            })?
        }
        _ => run_init.await,
    }
}

fn format_exit_status(status: ExitStatus) -> String {
    if let Some(code) = status.code() {
        return format!("exit code {code}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        if let Some(sig) = status.signal() {
            let name = match sig {
                libc::SIGHUP => Some("SIGHUP"),
                libc::SIGINT => Some("SIGINT"),
                libc::SIGQUIT => Some("SIGQUIT"),
                libc::SIGABRT => Some("SIGABRT"),
                libc::SIGBUS => Some("SIGBUS"),
                libc::SIGFPE => Some("SIGFPE"),
                libc::SIGKILL => Some("SIGKILL"),
                libc::SIGSEGV => Some("SIGSEGV"),
                libc::SIGPIPE => Some("SIGPIPE"),
                libc::SIGTERM => Some("SIGTERM"),
                _ => None,
            };
            return match name {
                Some(name) => format!("signal {sig} ({name})"),
                None => format!("signal {sig}"),
            };
        }
    }
    status.to_string()
}

struct HostExit {
    status: Option<ExitStatus>,
    killed: bool,
    error: Option<String>,
}

impl HostExit {
    fn settled(status: ExitStatus, killed: bool) -> Self {
        Self {
            status: Some(status),
            killed,
            error: None,
        }
    }

    fn failed(error: impl Into<String>) -> Self {
        Self {
            status: None,
            killed: false,
            error: Some(error.into()),
        }
    }

    fn settled_cleanly(&self) -> bool {
        self.status.is_some_and(|s| s.success()) && !self.killed && self.error.is_none()
    }

    fn exited_before_signal(&self) -> bool {
        self.status.is_some() && !self.killed
    }
}

impl std::fmt::Display for HostExit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Some(status) = self.status else {
            return f.write_str(self.error.as_deref().unwrap_or("unknown exit status"));
        };
        f.write_str(&format_exit_status(status))?;
        if self.killed {
            #[cfg(unix)]
            f.write_str("; sent SIGKILL to process group")?;
            #[cfg(not(unix))]
            f.write_str("; sent kill signal")?;
        }
        if let Some(error) = &self.error {
            write!(f, "; group cleanup failed: {error}")?;
        }
        Ok(())
    }
}

struct ManagedHost {
    #[cfg(unix)]
    group: maka_process::group::Group,
    #[cfg(not(unix))]
    child: Child,
}

#[cfg(unix)]
impl ManagedHost {
    fn spawn(cmd: Command) -> Result<(Self, tokio::process::ChildStdout), String> {
        let (group, streams) = maka_process::group::Group::spawn(cmd)
            .map_err(|e| format!("failed to spawn maka host serve: {e}"))?;
        let stdout = streams.stdout.expect("piped host stdout");
        Ok((Self { group }, stdout))
    }

    fn detach(&mut self) {
        self.group.detach_on_drop();
    }

    fn settle(&self, waited: std::io::Result<ExitStatus>, killed: bool) -> HostExit {
        match waited {
            Ok(status) => HostExit::settled(status, killed),
            Err(err) => match self.group.status() {
                Some(status) => HostExit {
                    status: Some(status),
                    killed,
                    error: Some(err.to_string()),
                },
                None => HostExit::failed(format!("wait failed: {err}")),
            },
        }
    }

    async fn wait_for_retirement(&mut self) -> Option<HostExit> {
        tokio::time::timeout(Duration::from_secs(5), self.group.wait())
            .await
            .ok()
            .map(|waited| self.settle(waited, false))
    }

    async fn ensure_stopped(&mut self, saw_stdout_eof: bool) -> Result<bool, String> {
        let observe = |e| format!("observe exit failed: {e}");
        if self.group.try_root_exited().map_err(observe)? {
            return Ok(false);
        }
        if saw_stdout_eof {
            // Linux closes pipes in exit_files() before exit_notify() marks the child waitable.
            match tokio::time::timeout(Duration::from_secs(2), self.group.root_exited()).await {
                Ok(Ok(())) => return Ok(false),
                Ok(Err(e)) => return Err(observe(e)),
                Err(_) if self.group.try_root_exited().map_err(observe)? => return Ok(false),
                Err(_) => {}
            }
        }
        self.group
            .terminate()
            .map_err(|e| format!("terminate failed: {e}"))
    }

    async fn reap_after_failure(&mut self, saw_stdout_eof: bool) -> HostExit {
        let killed = match self.ensure_stopped(saw_stdout_eof).await {
            Ok(killed) => killed,
            Err(err) => return HostExit::failed(err),
        };
        let waited = tokio::time::timeout(Duration::from_secs(5), self.group.wait())
            .await
            .unwrap_or_else(|_| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "timed out waiting for Host exit after termination",
                ))
            });
        self.settle(waited, killed)
    }
}

#[cfg(not(unix))]
impl ManagedHost {
    fn spawn(mut cmd: Command) -> Result<(Self, tokio::process::ChildStdout), String> {
        cmd.kill_on_drop(false);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to spawn maka host serve: {e}"))?;
        let stdout = child.stdout.take().expect("piped host stdout");
        Ok((Self { child }, stdout))
    }

    fn detach(&mut self) {}

    async fn wait_for_retirement(&mut self) -> Option<HostExit> {
        let waited = tokio::time::timeout(Duration::from_secs(5), self.child.wait())
            .await
            .ok()?;
        Some(waited.map_or_else(
            |e| HostExit::failed(format!("wait failed: {e}")),
            |s| HostExit::settled(s, false),
        ))
    }

    async fn reap_after_failure(&mut self, saw_stdout_eof: bool) -> HostExit {
        if let Ok(Some(status)) = self.child.try_wait() {
            return HostExit::settled(status, false);
        }
        if saw_stdout_eof
            && let Ok(Ok(status)) =
                tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await
        {
            return HostExit::settled(status, false);
        }
        let _ = self.child.start_kill();
        match tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await {
            Ok(Ok(status)) => HostExit::settled(status, true),
            Ok(Err(e)) => HostExit::failed(format!("wait failed: {e}")),
            Err(_) => HostExit::failed("timed out waiting for Host exit after termination"),
        }
    }
}

const INLINE_DIAGNOSTIC_BYTES: usize = 4 * 1024;

fn stderr_excerpt(bytes: &[u8]) -> String {
    let mut start = bytes.len().saturating_sub(INLINE_DIAGNOSTIC_BYTES);
    if start != 0 {
        while start < bytes.len() && (bytes[start] & 0b1100_0000) == 0b1000_0000 {
            start += 1;
        }
    }
    let text = String::from_utf8_lossy(&bytes[start..]);
    let text = text.trim();
    let start = text.ceil_char_boundary(text.len().saturating_sub(INLINE_DIAGNOSTIC_BYTES));
    text[start..].to_owned()
}

async fn read_bootstrap_stderr(path: &Path) -> std::io::Result<String> {
    let mut file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(error),
    };
    let offset = file
        .metadata()
        .await?
        .len()
        .saturating_sub(INLINE_DIAGNOSTIC_BYTES as u64);
    file.seek(SeekFrom::Start(offset)).await?;
    let mut tail = Vec::new();
    file.take(INLINE_DIAGNOSTIC_BYTES as u64)
        .read_to_end(&mut tail)
        .await?;
    Ok(stderr_excerpt(&tail))
}

pub(crate) async fn host_diagnostics(
    log_source: &HostLogSource,
    artifacts_dir: &Path,
    include_excerpt: bool,
) -> Option<String> {
    let mut details = Vec::new();
    match log_source.read_tail_bytes().await {
        Ok(Some(bytes)) => {
            if include_excerpt {
                let excerpt = stderr_excerpt(&bytes);
                if !excerpt.is_empty() {
                    details.push(excerpt);
                }
            }
            let dst = artifacts_dir.join("host.stderr.log");
            if let Err(error) = tokio::fs::write(&dst, &bytes).await {
                details.push(format!("failed writing {}: {error}", dst.display()));
            }
            return (!details.is_empty()).then(|| details.join("; "));
        }
        Ok(None) => {}
        Err(error) => details.push(format!("host stderr capture failed: {error}")),
    }
    if include_excerpt {
        match read_bootstrap_stderr(&artifacts_dir.join("host-serve.stderr.log")).await {
            Ok(excerpt) if !excerpt.is_empty() => details.push(excerpt),
            Ok(_) => {}
            Err(error) => details.push(format!("host bootstrap stderr read failed: {error}")),
        }
    }
    (!details.is_empty()).then(|| details.join("; "))
}

pub(crate) struct HostServerProcess {
    host: ManagedHost,
    pub(crate) socket_path: String,
    pub(crate) host_epoch: Uuid,
    stdout_drain: tokio::task::JoinHandle<()>,
}

impl HostServerProcess {
    pub(crate) fn detach(mut self) {
        self.host.detach();
        self.stdout_drain.abort();
    }

    pub(crate) async fn shutdown(&mut self) -> Result<(), String> {
        let retire_res = tokio::time::timeout(
            Duration::from_secs(5),
            HostClient::retire_with_options(
                Path::new(&self.socket_path),
                self.host_epoch,
                true,
                true,
            ),
        )
        .await
        .map_err(|_| "timed out requesting retirement".to_owned())
        .and_then(|result| result.map_err(|error| error.to_string()));

        let term = match self.host.wait_for_retirement().await {
            Some(term) => term,
            None => self.host.reap_after_failure(false).await,
        };
        let outcome = match retire_res {
            Ok(true) if term.settled_cleanly() => Ok(()),
            Ok(true) => Err(format!("maka host serve failed after retirement ({term})")),
            Ok(false) => Err(format!("maka host serve declined retirement ({term})")),
            Err(error) => Err(format!("maka host retire failed ({term}): {error}")),
        };
        self.stdout_drain.abort();
        outcome
    }
}

pub(crate) async fn spawn_host_serve(
    maka_bin: &Path,
    command_path: &OsStr,
    state_root: &Path,
    artifacts_dir: &Path,
    host_env: Option<&HostEnvironment>,
    budget: Budget,
) -> Result<HostServerProcess, String> {
    budget.check("host startup")?;
    let stderr_path = artifacts_dir.join("host-serve.stderr.log");
    let stderr_file = tokio::fs::File::create(&stderr_path)
        .await
        .map_err(|e| format!("failed creating {}: {e}", stderr_path.display()))?
        .into_std()
        .await;

    let mut cmd = Command::new(maka_bin);
    cmd.args(["host", "serve", "--root"])
        .arg(state_root)
        .env("PATH", command_path)
        .env("NO_PROXY", "localhost,127.0.0.1,::1,host.docker.internal")
        .env("no_proxy", "localhost,127.0.0.1,::1,host.docker.internal")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(stderr_file));

    if let Some(host_env) = host_env {
        host_env.apply(&mut cmd);
    }

    let (mut host, stdout) = ManagedHost::spawn(cmd)?;
    let handshake: Result<Option<(tokio::task::JoinHandle<()>, String, Uuid)>, String> = budget
        .run_startup(
            "host startup",
            "timed out waiting for maka host serve ready line",
            async {
                let mut stdout_lines = BufReader::new(stdout).lines();
                let mut ready_line = None;
                while let Some(line) = stdout_lines
                    .next_line()
                    .await
                    .map_err(|e| format!("failed reading host stdout: {e}"))?
                {
                    if let Ok(parsed) = serde_json::from_str::<Value>(&line)
                        && parsed["kind"].as_str() == Some("ready")
                    {
                        ready_line = Some(parsed);
                        break;
                    }
                }
                let Some(ready_line) = ready_line else {
                    return Ok(None);
                };

                let socket_path = ready_line["socketPath"]
                    .as_str()
                    .ok_or_else(|| format!("ready line missing socketPath: {ready_line}"))?
                    .to_owned();
                let epoch_str = ready_line["hostEpoch"]
                    .as_str()
                    .ok_or_else(|| format!("ready line missing hostEpoch: {ready_line}"))?;
                let host_epoch = Uuid::parse_str(epoch_str)
                    .map_err(|e| format!("invalid hostEpoch '{epoch_str}': {e}"))?;

                let stdout_drain = tokio::spawn(async move {
                    while let Ok(Some(_)) = stdout_lines.next_line().await {}
                });

                Ok(Some((stdout_drain, socket_path, host_epoch)))
            },
        )
        .await;

    let saw_stdout_eof = matches!(handshake, Ok(None));
    let failure = match handshake {
        Ok(Some((stdout_drain, socket_path, host_epoch))) => {
            return Ok(HostServerProcess {
                host,
                socket_path,
                host_epoch,
                stdout_drain,
            });
        }
        Ok(None) => None,
        Err(reason) => Some(reason),
    };
    let term = host.reap_after_failure(saw_stdout_eof).await;
    let reason = failure
        .as_deref()
        .unwrap_or(if term.exited_before_signal() {
            "maka host serve exited before printing ready line"
        } else {
            "maka host serve closed stdout before printing ready line"
        });
    Err(format!("{reason} ({term})"))
}
