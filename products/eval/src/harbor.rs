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
use std::num::{NonZeroU32, NonZeroU64};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use jiff::Timestamp;
use maka_agent_facts::accounting::{ModelTotals, ToolScope, ToolSummary, ToolTotals};
use maka_agent_facts::execution::ThinkingLevel;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::atif::{ParsedAtif, parse_artifacts};
use crate::guest::{DecisionModelConfig, GuestEvidence, GuestRunResult, Metering};

const HARBOR_AGENT_PLUGIN_PY: &str = include_str!("../harbor/maka_host_agent.py");
const STRIPPED_PROXY_ENV_VARS: [&str; 2] = ["ALL_PROXY", "all_proxy"];
const TEARDOWN_GRACE_SEC: f64 = 30.0;
pub(crate) const REQUIRED_BUNDLE_BINARIES: [&str; 3] = ["maka", "maka-python-worker", "maka-eval"];

#[cfg(unix)]
pub(crate) mod interrupt {
    use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

    static RECEIVED_SIGNAL: AtomicI32 = AtomicI32::new(0);
    static SIGNAL_COUNT: AtomicUsize = AtomicUsize::new(0);

    extern "C" fn handle_signal(sig: libc::c_int) {
        let _ = RECEIVED_SIGNAL.compare_exchange(0, sig, Ordering::SeqCst, Ordering::SeqCst);
        SIGNAL_COUNT.fetch_add(1, Ordering::SeqCst);
    }

    pub(crate) struct Guard {
        prev_int: libc::sigaction,
        prev_term: libc::sigaction,
    }

    impl Guard {
        pub(crate) fn install() -> Self {
            RECEIVED_SIGNAL.store(0, Ordering::SeqCst);
            SIGNAL_COUNT.store(0, Ordering::SeqCst);
            // SAFETY: `handle_signal` only executes async-signal-safe atomic operations, and
            // `sigaction` structs are zero-initialized before passing to `libc::sigaction`.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction =
                    handle_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
                action.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&mut action.sa_mask);

                let mut prev_int: libc::sigaction = std::mem::zeroed();
                let mut prev_term: libc::sigaction = std::mem::zeroed();
                libc::sigaction(libc::SIGINT, &action, &mut prev_int);
                libc::sigaction(libc::SIGTERM, &action, &mut prev_term);
                Self {
                    prev_int,
                    prev_term,
                }
            }
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: Restores the exact `sigaction` structs captured in `install()`.
            unsafe {
                libc::sigaction(libc::SIGINT, &self.prev_int, std::ptr::null_mut());
                libc::sigaction(libc::SIGTERM, &self.prev_term, std::ptr::null_mut());
            }
        }
    }

    pub(crate) fn signal() -> Option<i32> {
        match RECEIVED_SIGNAL.load(Ordering::SeqCst) {
            0 => None,
            sig => Some(sig),
        }
    }

    pub(crate) fn force_kill_requested() -> bool {
        SIGNAL_COUNT.load(Ordering::SeqCst) >= 2
    }

    pub(crate) fn signal_process_group(pgid: u32, sig: i32) {
        let Ok(pid) = libc::pid_t::try_from(pgid) else {
            return;
        };
        // SAFETY: `pgid` belongs to a child spawned with `process_group(0)` that has not yet
        // been reaped, so the process group ID cannot have been recycled.
        unsafe {
            libc::kill(-pid, sig);
        }
    }
}

#[cfg(not(unix))]
pub(crate) mod interrupt {
    pub(crate) struct Guard;

    impl Guard {
        pub(crate) fn install() -> Self {
            Self
        }
    }

    pub(crate) fn signal() -> Option<i32> {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostEnvRef {
    pub target: String,
    pub host_var: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "guestStatus",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum GuestOutcome {
    Completed,
    SubjectStopped { stop_reason: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub(crate) enum TrialOutcome {
    Scored {
        #[serde(flatten)]
        guest: GuestOutcome,
        reward: f64,
        steps_observed: u32,
        metering: Metering,
        models: Box<ModelTotals>,
        tools: ToolTotals,
        #[serde(default = "default_legacy_tool_scope")]
        tool_scope: Option<ToolScope>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cell_tools: Option<Box<ToolTotals>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by_tool: Option<Vec<ToolSummary>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reported_cost_usd: Option<f64>,
    },
    InfraFailed {
        error: String,
    },
}

fn maka_tool_scope(evidence: &GuestEvidence) -> ToolScope {
    if evidence.cell_tools.is_some() {
        ToolScope::Provider
    } else {
        ToolScope::All
    }
}

fn default_legacy_tool_scope() -> Option<ToolScope> {
    Some(ToolScope::All)
}

fn default_sandbox_mode() -> maka_sandbox::Mode {
    maka_sandbox::Mode::DangerFullAccess
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ReadOnlyMount {
    pub source: PathBuf,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, clap::Args)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[group(id = "maka_subject", multiple = true)]
pub(crate) struct MakaSubjectConfig {
    #[arg(long)]
    pub bundle_dir: PathBuf,
    #[arg(long)]
    pub provider: String,
    #[arg(long = "model")]
    #[serde(alias = "model")]
    pub model_id: String,
    #[arg(long)]
    pub api_key_env: String,
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[arg(long, value_parser = parse_thinking_level)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<ThinkingLevel>,
    #[arg(long, value_parser = parse_sandbox_mode, default_value = "danger-full-access")]
    #[serde(default = "default_sandbox_mode")]
    pub sandbox_mode: maka_sandbox::Mode,
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_steps: Option<NonZeroU32>,
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<NonZeroU64>,
    #[arg(long, value_name = "JSON", value_parser = parse_decision_model)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_model: Option<DecisionModelConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct HarborSubjectConfig {
    pub agent: String,
    pub provider: Option<String>,
    #[serde(alias = "model")]
    pub model_id: Option<String>,
    pub api_key_env: Option<String>,
    pub base_url: Option<String>,
    pub model_api_format: Option<String>,
    pub thinking_level: Option<ThinkingLevel>,
    pub version: Option<String>,
    pub max_turns: Option<NonZeroU32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mounts: Vec<ReadOnlyMount>,
    pub timeout_ms: Option<NonZeroU64>,
    pub setup_timeout_ms: Option<NonZeroU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum SubjectConfig {
    Maka(MakaSubjectConfig),
    Harbor(HarborSubjectConfig),
}

impl SubjectConfig {
    pub(crate) fn timeout_ms(&self) -> Option<NonZeroU64> {
        match self {
            Self::Maka(m) => m.timeout_ms,
            Self::Harbor(h) => h.timeout_ms,
        }
    }

    pub(crate) fn deserialize_with_default_kind<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Self, D::Error> {
        let mut map = Map::<String, Value>::deserialize(deserializer)?;
        map.entry("kind").or_insert_with(|| json!("maka"));
        let subject = Self::deserialize(Value::Object(map)).map_err(serde::de::Error::custom)?;
        subject
            .check_artifact_input()
            .map_err(serde::de::Error::custom)?;
        Ok(subject)
    }

    fn check_artifact_input(&self) -> Result<(), String> {
        match self {
            Self::Maka(maka) => {
                validate_url("baseUrl", maka.base_url.as_deref())?;
                let decision_url = maka.decision_model.as_ref().map(|d| d.url.as_str());
                validate_url("decisionModel.url", decision_url)?;
            }
            Self::Harbor(hb) => {
                validate_url("baseUrl", hb.base_url.as_deref())?;
                for entry in &hb.env {
                    parse_env_ref("agent env", entry)?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, clap::Args)]
pub(crate) struct HarborRunCliOptions {
    #[arg(long = "task")]
    pub task_path: PathBuf,
    #[arg(long = "out")]
    pub out_dir: PathBuf,
    #[arg(long, default_value = "harbor")]
    pub harbor_bin: String,
    #[arg(long)]
    pub force_build: bool,
    #[command(flatten)]
    pub subject: MakaSubjectConfig,
    #[arg(long = "verifier-env", value_name = "KEY[=${HOST_VAR}]")]
    pub verifier_env: Vec<String>,
}

pub(crate) struct HarborRunOptions<'a> {
    pub task_path: &'a Path,
    pub out_dir: &'a Path,
    pub harbor_bin: &'a str,
    pub force_build: bool,
    pub subject: &'a SubjectConfig,
    pub verifier_env: &'a [String],
}

pub(crate) fn parse_thinking_level(raw: &str) -> Result<ThinkingLevel, String> {
    serde_json::from_value(Value::String(raw.to_owned())).map_err(|e| e.to_string())
}

pub(crate) fn parse_sandbox_mode(raw: &str) -> Result<maka_sandbox::Mode, String> {
    serde_json::from_value(Value::String(raw.to_owned())).map_err(|e| e.to_string())
}

pub(crate) fn parse_decision_model(raw: &str) -> Result<DecisionModelConfig, String> {
    serde_json::from_str(raw).map_err(|e| e.to_string())
}

pub(crate) fn validate_decision_model(config: &DecisionModelConfig) -> Result<(), String> {
    validate_url("decisionModel.url", Some(&config.url))?;
    if config.model.trim().is_empty() {
        return Err("decisionModel.model must not be empty".into());
    }
    validate_api_key_env(&config.api_key_env).map_err(|e| format!("decisionModel: {e}"))
}

pub(crate) fn validate_api_key_env(api_key_env: &str) -> Result<(), String> {
    if api_key_env.trim().is_empty() {
        return Err("api-key-env must not be empty".into());
    }
    if !is_valid_env_var_name(api_key_env) {
        return Err(
            "invalid api-key-env: expected an environment variable name [A-Za-z_][A-Za-z0-9_]*"
                .into(),
        );
    }
    if STRIPPED_PROXY_ENV_VARS.contains(&api_key_env) {
        return Err(format!(
            "api-key-env '{api_key_env}' is stripped by maka-eval before invoking harbor"
        ));
    }
    if std::env::var(api_key_env)
        .unwrap_or_default()
        .trim()
        .is_empty()
    {
        return Err("configured api-key-env variable is unset or empty".into());
    }
    Ok(())
}

fn validate_mounts(mounts: &mut [ReadOnlyMount]) -> Result<(), String> {
    let mut targets = BTreeSet::new();
    for mount in mounts {
        let target = mount.target.as_str();
        let path = target
            .strip_prefix('/')
            .filter(|p| !p.is_empty() && !p.chars().any(char::is_control))
            .ok_or_else(|| {
                format!("invalid mount target '{target}': expected a non-root absolute POSIX path")
            })?;
        if path.split('/').any(|part| matches!(part, "" | "." | "..")) {
            return Err(format!(
                "invalid mount target '{target}': path must be normalized"
            ));
        }
        if path == "logs" || path.starts_with("logs/") {
            return Err(format!(
                "invalid mount target '{target}': '/logs' is reserved by Harbor trial artifacts"
            ));
        }
        if !targets.insert(target) {
            return Err(format!("duplicate mount target '{target}'"));
        }
        mount.source = std::fs::canonicalize(&mount.source).map_err(|err| {
            format!(
                "failed to resolve mount source {}: {err}",
                mount.source.display()
            )
        })?;
    }
    Ok(())
}

fn trim_non_empty(value: &mut Option<String>) {
    *value = value
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
}

pub(crate) fn validate_subject(subject: &mut SubjectConfig) -> Result<(), String> {
    match subject {
        SubjectConfig::Maka(maka) => {
            validate_url("baseUrl", maka.base_url.as_deref())?;
            if maka.provider.trim().is_empty() || maka.model_id.trim().is_empty() {
                return Err("provider and model must not be empty".into());
            }
            if let Some(decision_model) = &maka.decision_model {
                validate_decision_model(decision_model)?;
            }
            validate_api_key_env(&maka.api_key_env)?;
            let bundle_dir = std::fs::canonicalize(&maka.bundle_dir).map_err(|e| {
                format!(
                    "failed to resolve bundle dir {}: {e}",
                    maka.bundle_dir.display()
                )
            })?;
            for required in REQUIRED_BUNDLE_BINARIES {
                let bin = bundle_dir.join(required);
                if !bin.is_file() {
                    return Err(format!("bundle missing required binary: {}", bin.display()));
                }
            }
            maka.bundle_dir = bundle_dir;
            Ok(())
        }
        SubjectConfig::Harbor(hb) => {
            hb.agent = hb.agent.trim().to_owned();
            if hb.agent.is_empty() {
                return Err("harbor agent name must not be empty".into());
            }
            trim_non_empty(&mut hb.provider);
            trim_non_empty(&mut hb.model_id);
            if hb.provider.is_some() != hb.model_id.is_some()
                || (hb.provider.is_none() && !is_non_llm_harbor_agent(&hb.agent))
            {
                return Err(format!(
                    "harbor agent '{}' requires both 'provider' and 'modelId'",
                    hb.agent
                ));
            }
            trim_non_empty(&mut hb.api_key_env);
            if let Some(api_key_env) = &hb.api_key_env {
                validate_api_key_env(api_key_env)?;
            }
            resolve_env_refs("agent env", &hb.env)?;
            validate_mounts(&mut hb.mounts)
        }
    }
}

pub(crate) fn validate_url(label: &str, value: Option<&str>) -> Result<(), String> {
    let Some(url) = value else { return Ok(()) };
    if url.contains(['@', '?', '#']) {
        return Err(format!(
            "{label} cannot contain userinfo, a query, or a fragment"
        ));
    }
    let host = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .and_then(|tail| tail.split('/').next());

    if host.is_none_or(|h| h.is_empty() || h.starts_with(':'))
        || url.contains('\\')
        || url.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!("{label} must be an absolute HTTP(S) URL"));
    }
    Ok(())
}

fn is_valid_env_var_name(key: &str) -> bool {
    !key.is_empty()
        && (key.as_bytes()[0].is_ascii_alphabetic() || key.as_bytes()[0] == b'_')
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn parse_env_ref(label: &str, raw: &str) -> Result<HostEnvRef, String> {
    let (target, host) = match raw.split_once('=') {
        Some((target, expr)) => (
            target,
            expr.strip_prefix("${").and_then(|s| s.strip_suffix('}')),
        ),
        None => (raw, Some(raw)),
    };
    if !is_valid_env_var_name(target) {
        return Err(format!(
            "invalid {label}: expected KEY or KEY=${{HOST_VAR}}"
        ));
    }
    let host = host.filter(|host| is_valid_env_var_name(host)).ok_or_else(|| {
        format!("invalid {label} for '{target}': only host env references KEY or KEY=${{HOST_VAR}} are allowed")
    })?;
    Ok(HostEnvRef {
        target: target.into(),
        host_var: host.into(),
    })
}

fn resolve_env_refs(label: &str, raw: &[String]) -> Result<Vec<HostEnvRef>, String> {
    let mut targets = BTreeSet::new();
    raw.iter()
        .map(|item| {
            let entry = parse_env_ref(label, item)?;
            let host = entry.host_var.as_str();
            if !targets.insert(entry.target.clone()) {
                return Err(format!("duplicate {label} key '{}'", entry.target));
            }
            if STRIPPED_PROXY_ENV_VARS.contains(&host) {
                return Err(format!(
                    "{label} host variable '{host}' is stripped by maka-eval before invoking harbor"
                ));
            }
            if std::env::var_os(host).is_none() {
                return Err(format!("{label} host variable '{host}' is not set"));
            }
            Ok(entry)
        })
        .collect()
}

pub(crate) fn validate_verifier_env(raw_entries: &[String]) -> Result<(), String> {
    resolve_env_refs("--verifier-env", raw_entries).map(|_| ())
}

// Harbor 0.26.0's `Trial._init_agent` only forwards `agent_timeout_sec` to `OracleAgent`,
// and `AgentConfig` only accepts an absolute `override_timeout_sec` (no relative teardown grace),
// so `maka-eval` reads `[agent].timeout_sec` from `task.toml` directly for single-step tasks.
#[derive(Deserialize)]
struct TaskToml {
    agent: Option<TaskAgentToml>,
    #[serde(default)]
    steps: Vec<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct TaskAgentToml {
    timeout_sec: Option<f64>,
}

pub(crate) fn validate_task_toml(task_toml: &Path, validate_timeout: bool) -> Result<(), String> {
    parse_task_timeout_ms(task_toml, validate_timeout).map(|_| ())
}

fn parse_task_timeout_ms(
    task_toml: &Path,
    validate_timeout: bool,
) -> Result<Option<NonZeroU64>, String> {
    let raw = std::fs::read_to_string(task_toml)
        .map_err(|e| format!("failed to read {}: {e}", task_toml.display()))?;
    let parsed: TaskToml =
        toml::from_str(&raw).map_err(|e| format!("invalid {}: {e}", task_toml.display()))?;
    if !parsed.steps.is_empty() {
        return Err(format!(
            "multi-step tasks ([[steps]]) in {} are not supported by maka-eval",
            task_toml.display()
        ));
    }
    let Some(secs) = parsed
        .agent
        .and_then(|agent| agent.timeout_sec)
        .filter(|_| validate_timeout)
    else {
        return Ok(None);
    };
    if !secs.is_finite() || secs <= 0.0 {
        return Err(format!(
            "invalid [agent].timeout_sec in {}: must be finite and > 0",
            task_toml.display()
        ));
    }
    let ms = (secs * 1000.0).ceil().max(1.0);
    if !ms.is_finite() || ms >= u64::MAX as f64 {
        return Err(format!(
            "invalid [agent].timeout_sec in {}: overflows u64 ms",
            task_toml.display()
        ));
    }
    Ok(NonZeroU64::new(ms as u64))
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PhaseTimings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_setup_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_execution_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verifier_ms: Option<u64>,
}

fn extract_phase_timings(trial_json: &Value) -> PhaseTimings {
    PhaseTimings {
        agent_setup_ms: timing_span_ms(&trial_json["agent_setup"]),
        agent_execution_ms: timing_span_ms(&trial_json["agent_execution"]),
        verifier_ms: timing_span_ms(&trial_json["verifier"]),
    }
}

fn timing_span_ms(section: &Value) -> Option<u64> {
    let start_ns = parse_rfc3339_unix_ns(section.get("started_at")?.as_str()?)?;
    let end_ns = parse_rfc3339_unix_ns(section.get("finished_at")?.as_str()?)?;
    let delta_ns = u128::try_from(end_ns - start_ns).ok()?;
    u64::try_from((delta_ns + 500_000) / 1_000_000).ok()
}

fn parse_rfc3339_unix_ns(raw: &str) -> Option<i128> {
    Some(raw.parse::<Timestamp>().ok()?.as_nanosecond())
}

fn is_non_llm_harbor_agent(agent: &str) -> bool {
    matches!(agent, "nop" | "oracle")
}

struct NativeGrade<'a> {
    guest: GuestOutcome,
    reward: f64,
    exception_type: &'a str,
}

fn grade_harbor_native(
    harbor_status: ExitStatus,
    trial_json: &Value,
) -> Result<NativeGrade<'_>, String> {
    // Harbor's unknown-error policy can mark verifier rewards valid after an agent setup error.
    let exception = &trial_json["exception_info"];
    let kind = exception["exception_type"]
        .as_str()
        .unwrap_or("UnknownError");
    let started = trial_json["agent_execution"]["started_at"]
        .as_str()
        .is_some_and(|s| !s.is_empty());
    let stopped = !exception.is_null();
    let guest = if stopped {
        let message = exception["exception_message"]
            .as_str()
            .or_else(|| exception["message"].as_str())
            .unwrap_or("")
            .trim();
        if !matches!(
            kind,
            "AgentTimeoutError"
                | "ContextWindowExceededError"
                | "ContextLengthExceededError"
                | "OutputTokenExceededError"
                | "OutputLengthExceededError"
                | "AgentSafetyRefusalError"
                | "ContentPolicyViolationError"
                | "NonZeroAgentExitCodeError"
        ) {
            return Err(format!(
                "harbor trial recorded exception ({kind}): {message}"
            ));
        }
        if !started {
            return Err(format!(
                "harbor agent failed before execution started ({kind}): {message}"
            ));
        }
        GuestOutcome::SubjectStopped {
            stop_reason: if message.is_empty() {
                kind.into()
            } else {
                format!("{kind}: {message}")
            },
        }
    } else if harbor_status.success() {
        GuestOutcome::Completed
    } else {
        return Err(format!(
            "harbor run failed ({harbor_status}) without recording exception_info"
        ));
    };

    Ok(NativeGrade {
        guest,
        reward: extract_valid_reward(trial_json)?,
        exception_type: kind,
    })
}

fn classify_harbor_native(
    agent_name: &str,
    grade: NativeGrade<'_>,
    has_trajectory: bool,
    evidence: ParsedAtif,
) -> Result<TrialOutcome, String> {
    let ParsedAtif {
        steps_observed,
        has_execution_evidence,
        has_tool_evidence,
        models,
        tools,
        by_tool,
        reported_cost_usd,
    } = evidence;

    if grade.exception_type == "NonZeroAgentExitCodeError" && !has_execution_evidence {
        return Err(
            "harbor agent exited non-zero without recording any trajectory steps or model usage"
                .into(),
        );
    }
    let llm_agent = !is_non_llm_harbor_agent(agent_name);
    if has_trajectory && llm_agent && !has_execution_evidence {
        return Err("harbor trajectory contains no execution evidence".into());
    }

    let unmetered = llm_agent && models.input.known == 0 && models.output.known == 0;
    Ok(TrialOutcome::Scored {
        guest: grade.guest,
        reward: grade.reward,
        steps_observed,
        metering: Metering::settle(
            &models,
            grade.exception_type == "AgentTimeoutError" || unmetered,
        ),
        models: Box::new(models),
        tools,
        tool_scope: has_tool_evidence.then_some(ToolScope::Provider),
        cell_tools: None,
        by_tool: has_tool_evidence.then_some(by_tool),
        reported_cost_usd,
    })
}

pub(crate) struct HarborRunOutcome {
    pub wall_duration_ms: u64,
    pub timings: PhaseTimings,
    pub transcript_path: Option<PathBuf>,
    pub trajectory_path: Option<PathBuf>,
    pub outcome: TrialOutcome,
    trial_path: Option<PathBuf>,
    exception: Value,
    maka_guest: Option<GuestRunResult>,
    maka_guest_path: Option<PathBuf>,
}

impl HarborRunOutcome {
    pub(crate) fn settle(self) -> (Value, Result<(), String>) {
        let reward = match &self.outcome {
            TrialOutcome::Scored { reward, .. } => Ok(*reward),
            TrialOutcome::InfraFailed { error } => Err(error.clone()),
        };
        let guest = self.guest_json();
        let summary = json!({
            "reward": reward.as_ref().ok(), "wallDurationMs": self.wall_duration_ms,
            "agentSetupMs": self.timings.agent_setup_ms,
            "agentExecutionMs": self.timings.agent_execution_ms, "verifierMs": self.timings.verifier_ms,
            "exceptionInfo": self.exception, "guest": guest,
            "guestResultPath": self.maka_guest_path, "transcriptPath": self.transcript_path,
            "harborResultPath": self.trial_path,
        });
        (summary, reward.map(|_| ()))
    }

    fn guest_json(&self) -> Value {
        let Some(result) = &self.maka_guest else {
            return Value::Null;
        };
        let mut guest = json!({"status": "completed"});
        let (evidence, metering) = match result {
            GuestRunResult::Completed {
                evidence,
                settlement,
            }
            | GuestRunResult::SubjectStopped {
                evidence,
                settlement,
                ..
            } => (Some(evidence.as_ref()), Some(settlement.metering)),
            GuestRunResult::InfraFailed {
                infra_error,
                evidence,
            } => {
                guest = json!({"status": "infraFailed", "infraError": infra_error});
                (evidence.as_deref(), None)
            }
        };
        if let GuestRunResult::SubjectStopped { stop_reason, .. } = result {
            guest = json!({"status": "subjectStopped", "stopReason": stop_reason});
        }
        if let Some(ev) = evidence {
            guest["stepsObserved"] = json!(ev.steps_observed);
            guest["execution"] = json!(ev.execution);
            guest["usage"] = json!(ev.host_usage.summary);
            guest["toolScope"] = json!(maka_tool_scope(ev));
            if let Some(cell) = &ev.cell_tools {
                guest["cellTools"] = json!(cell);
            }
            if let Some(calls) = &ev.model_calls {
                guest["modelCalls"] = json!(calls);
            }
        }
        if let Some(metering) = metering {
            let (label, cost) = match metering {
                Metering::Complete { cost_usd } => ("complete", cost_usd),
                Metering::LowerBound => ("lower_bound", None),
            };
            guest["metering"] = json!(label);
            guest["costUsd"] = json!(cost);
        }
        guest
    }
}

fn classify_maka(
    guest: Option<&GuestRunResult>,
    transcript: Option<&Path>,
    status: ExitStatus,
    trial: &Value,
) -> Result<TrialOutcome, String> {
    let (guest, evidence, metering) = match guest {
        Some(GuestRunResult::Completed {
            evidence,
            settlement,
        }) => (GuestOutcome::Completed, evidence, settlement.metering),
        Some(GuestRunResult::SubjectStopped {
            stop_reason,
            evidence,
            settlement,
        }) => (
            GuestOutcome::SubjectStopped {
                stop_reason: stop_reason.clone(),
            },
            evidence,
            settlement.metering,
        ),
        Some(GuestRunResult::InfraFailed { infra_error, .. }) => {
            return Err(format!("guest infrastructure failed: {infra_error}"));
        }
        None => {
            check_maka_reward(status, trial)?;
            return Err("missing guest-result.json from trial artifacts".into());
        }
    };
    let reward = check_maka_reward(status, trial)?;
    if transcript.is_none() {
        return Err(format!(
            "missing exported transcript.json artifact: {transcript:?}"
        ));
    }
    let usage = &evidence.host_usage.summary;
    Ok(TrialOutcome::Scored {
        guest,
        reward,
        steps_observed: evidence.steps_observed,
        metering,
        models: Box::new(usage.models.clone()),
        tools: usage.tools.clone(),
        tool_scope: Some(maka_tool_scope(evidence)),
        cell_tools: evidence
            .cell_tools
            .as_ref()
            .map(|cell| Box::new(cell.totals.clone())),
        by_tool: Some(usage.by_tool.clone()),
        reported_cost_usd: None,
    })
}

fn build_harbor_job_config(
    subject: &SubjectConfig,
    task_path: &Path,
    jobs_dir: &Path,
    job_name: &str,
    force_build: bool,
    effective_timeout_ms: Option<NonZeroU64>,
) -> Result<Value, String> {
    let (agent_cfg, mounts, override_error_policy, setup_multiplier) = match subject {
        SubjectConfig::Maka(maka) => {
            let mut agent_cfg = json!({
                "import_path": "maka_host_agent:MakaHostAgent",
                "model_name": format!("{}/{}", maka.provider, maka.model_id),
                "skip_model_parsing": true,
                "kwargs": {
                    // Named `endpoint_url` because Harbor `BaseAgent.preflight` rejects `kwargs["base_url"]` when `capabilities.base_url` is false.
                    "endpoint_url": maka.base_url,
                    "api_key_env": maka.api_key_env,
                    "provider": maka.provider,
                    "model_id": maka.model_id,
                    "thinking_level": maka.thinking_level,
                    "sandbox_mode": maka.sandbox_mode,
                    "max_steps": maka.max_steps.map(NonZeroU32::get),
                    "timeout_ms": effective_timeout_ms.map(NonZeroU64::get),
                    "decision_model": maka.decision_model,
                }
            });
            if let Some(timeout_ms) = effective_timeout_ms {
                // The outer Harbor timeout can interrupt guest artifact upload.
                agent_cfg["override_timeout_sec"] =
                    json!((timeout_ms.get() as f64 / 1000.0) + TEARDOWN_GRACE_SEC);
            }
            let mounts = vec![json!({
                "type": "bind", "source": maka.bundle_dir, "target": "/opt/maka-agent", "read_only": true
            })];
            let no_grade = json!({
                "should_retry": false, "should_grade": false, "has_valid_reward": false
            });
            let error_policy = json!({"MakaInfraError": no_grade, "AgentTimeoutError": no_grade});
            (agent_cfg, mounts, error_policy, 3.0)
        }
        SubjectConfig::Harbor(hb) => {
            let kwargs: Map<_, _> = [
                ("reasoning_effort", json!(hb.thinking_level)),
                (
                    "version",
                    json!(
                        hb.version
                            .as_deref()
                            .filter(|value| !value.trim().is_empty())
                    ),
                ),
                ("max_turns", json!(hb.max_turns)),
            ]
            .into_iter()
            .filter(|(_, value)| !value.is_null())
            .map(|(key, value)| (key.into(), value))
            .collect();
            let mut agent = json!({
                "name": hb.agent, "kwargs": kwargs, "base_url": hb.base_url,
                "model_name": hb.provider.as_ref().zip(hb.model_id.as_ref()).map(|(p,m)| format!("{p}/{m}")),
                "model_api_key_name": hb.api_key_env, "model_api_format": hb.model_api_format,
                "override_timeout_sec": hb.timeout_ms.map(|ms| ms.get() as f64 / 1000.0),
                "override_setup_timeout_sec": hb.setup_timeout_ms.map(|ms| ms.get() as f64 / 1000.0),
            });
            agent
                .as_object_mut()
                .expect("agent config object")
                .retain(|_, v| !v.is_null());
            let env: Map<_, _> = resolve_env_refs("agent env", &hb.env)?
                .into_iter()
                .map(|entry| (entry.target, json!(format!("${{{}}}", entry.host_var))))
                .collect();
            if !env.is_empty() {
                agent["env"] = Value::Object(env);
            }
            let mounts = hb.mounts.iter().map(|mount| json!({
                "type": "bind", "source": mount.source, "target": mount.target, "read_only": true
            })).collect();
            (agent, mounts, json!({}), 1.0)
        }
    };
    let mut environment = json!({"type": "docker", "force_build": force_build, "delete": true});
    if !mounts.is_empty() {
        environment["mounts"] = Value::Array(mounts);
    }
    Ok(json!({
        "job_name": job_name,
        "jobs_dir": jobs_dir,
        "n_attempts": 1,
        "timeout_multiplier": 1.0,
        "agent_setup_timeout_multiplier": setup_multiplier,
        "n_concurrent_trials": 1,
        "retry": {"max_retries": 0},
        "override_error_policy": override_error_policy,
        "environment": environment,
        "agents": [agent_cfg],
        "tasks": [{"path": task_path}]
    }))
}

pub(crate) fn run_trial(
    opts: HarborRunOptions<'_>,
    log_prefix: Option<&str>,
    watch_interrupt: bool,
) -> Result<HarborRunOutcome, String> {
    let verifier_env = resolve_env_refs("--verifier-env", opts.verifier_env)?;

    let task_path = std::fs::canonicalize(opts.task_path).map_err(|e| {
        format!(
            "failed to resolve task path {}: {e}",
            opts.task_path.display()
        )
    })?;
    let task_toml = task_path.join("task.toml");
    if !task_toml.is_file() {
        return Err(format!(
            "task directory missing task.toml: {}",
            task_path.display()
        ));
    }
    let subject = opts.subject;
    let timeout = subject.timeout_ms();
    let effective_timeout_ms = timeout.or(parse_task_timeout_ms(&task_toml, timeout.is_none())?);

    std::fs::create_dir_all(opts.out_dir)
        .map_err(|e| format!("failed to create out dir {}: {e}", opts.out_dir.display()))?;
    let out_dir = std::fs::canonicalize(opts.out_dir)
        .map_err(|e| format!("failed to canonicalize out dir: {e}"))?;

    let jobs_dir = out_dir.join("harbor-jobs");
    let job_name = format!("run-{}", Uuid::new_v4());
    let config_path = out_dir.join("harbor-job-config.json");

    let mut config = build_harbor_job_config(
        subject,
        &task_path,
        &jobs_dir,
        &job_name,
        opts.force_build,
        effective_timeout_ms,
    )?;
    if matches!(subject, SubjectConfig::Maka(_)) {
        let init_compose_path = out_dir.join("harbor-init-compose.yaml");
        // Harbor's keepalive shell does not reap orphaned descendants, which can keep a killed process group visible.
        std::fs::write(&init_compose_path, "services:\n  main:\n    init: true\n")
            .map_err(|e| format!("failed to write {}: {e}", init_compose_path.display()))?;
        config["environment"]["extra_docker_compose"] = json!([init_compose_path]);
    }
    let encoded = serde_json::to_string_pretty(&config)
        .map_err(|e| format!("failed to serialize harbor config: {e}"))?;
    std::fs::write(&config_path, format!("{encoded}\n"))
        .map_err(|e| format!("failed to write {}: {e}", config_path.display()))?;

    let mut harbor_cmd = Command::new(opts.harbor_bin);
    harbor_cmd
        .args(["run", "-c"])
        .arg(&config_path)
        .stdin(Stdio::null());
    for key in STRIPPED_PROXY_ENV_VARS {
        harbor_cmd.env_remove(key);
    }
    if matches!(subject, SubjectConfig::Maka(_)) {
        let plugin_dir = materialize_harbor_plugin(&out_dir)?;
        let pythonpath =
            prepend_search_path(&plugin_dir, std::env::var_os("PYTHONPATH").as_deref())?;
        harbor_cmd.env("PYTHONPATH", pythonpath);
    }
    if let Some(prefix) = log_prefix {
        let log = |ext| {
            let p = out_dir.join(format!("{prefix}.{ext}.log"));
            std::fs::File::create(&p).map_err(|e| format!("failed to create {}: {e}", p.display()))
        };
        harbor_cmd
            .stdout(Stdio::from(log("stdout")?))
            .stderr(Stdio::from(log("stderr")?));
    } else {
        harbor_cmd.stdout(Stdio::inherit()).stderr(Stdio::inherit());
    }
    for entry in &verifier_env {
        harbor_cmd.args([
            "--verifier-env",
            &format!("{}=${{{}}}", entry.target, entry.host_var),
        ]);
    }
    if watch_interrupt && let Some(sig) = interrupt::signal() {
        return Err(format!("batch interrupted by signal {sig}"));
    }
    #[cfg(unix)]
    if watch_interrupt {
        use std::os::unix::process::CommandExt as _;
        harbor_cmd.process_group(0);
    }
    let harbor_started = std::time::Instant::now();
    let mut child = harbor_cmd
        .spawn()
        .map_err(|e| format!("failed to spawn '{}': {e}", opts.harbor_bin))?;
    let status = wait_for_harbor(&mut child, opts.harbor_bin, watch_interrupt)?;
    let wall_duration_ms = u64::try_from(harbor_started.elapsed().as_millis()).unwrap_or(u64::MAX);

    let job_dir = jobs_dir.join(&job_name);
    let read_trial_result = || -> Result<(PathBuf, Value), String> {
        let path = find_trial_result_json(&job_dir)?.ok_or_else(|| {
            format!(
                "harbor exited ({status}) without producing a trial result.json under {}",
                job_dir.display()
            )
        })?;
        let raw = std::fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let json: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("invalid trial result.json {}: {e}", path.display()))?;
        Ok((path, json))
    };
    let mut run = HarborRunOutcome {
        wall_duration_ms,
        timings: PhaseTimings::default(),
        outcome: TrialOutcome::InfraFailed {
            error: String::new(),
        },
        transcript_path: None,
        trajectory_path: None,
        trial_path: None,
        exception: Value::Null,
        maka_guest: None,
        maka_guest_path: None,
    };
    let (path, trial) = match read_trial_result() {
        Ok(result) => result,
        Err(error) => {
            run.outcome = TrialOutcome::InfraFailed { error };
            return Ok(run);
        }
    };
    let agent_dir = path
        .parent()
        .ok_or("trial result.json has no parent directory")?
        .join("agent");
    run.timings = extract_phase_timings(&trial);
    let outcome = match subject {
        SubjectConfig::Maka(_) => {
            let maka = agent_dir.join("maka");
            let guest_path = maka.join("guest-result.json");
            run.maka_guest = match std::fs::read_to_string(&guest_path) {
                Ok(raw) => Some(
                    serde_json::from_str::<Value>(&raw)
                        .and_then(serde_json::from_value)
                        .unwrap_or_else(|e| {
                            GuestRunResult::infra_error(format!(
                                "invalid guest-result.json {}: {e}",
                                guest_path.display()
                            ))
                        }),
                ),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => Some(GuestRunResult::infra_error(format!(
                    "failed to read {}: {e}",
                    guest_path.display()
                ))),
            };
            run.maka_guest_path = run.maka_guest.as_ref().map(|_| guest_path);
            let transcript = maka.join("transcript.json");
            run.transcript_path = transcript.is_file().then_some(transcript);
            classify_maka(
                run.maka_guest.as_ref(),
                run.transcript_path.as_deref(),
                status,
                &trial,
            )
        }
        SubjectConfig::Harbor(hb) => {
            let trajectory = agent_dir.join("trajectory.json");
            run.trajectory_path = trajectory.is_file().then_some(trajectory);
            let trajectory = run.trajectory_path.as_deref();
            grade_harbor_native(status, &trial).and_then(|grade| {
                let evidence = parse_artifacts(
                    trajectory,
                    trial.get("agent_result"),
                    hb.provider.as_deref(),
                    hb.model_id.as_deref(),
                )?;
                classify_harbor_native(&hb.agent, grade, trajectory.is_some(), evidence)
            })
        }
    };
    run.outcome = outcome.unwrap_or_else(|error| TrialOutcome::InfraFailed { error });
    run.trial_path = Some(path);
    run.exception = trial.get("exception_info").cloned().unwrap_or_default();
    Ok(run)
}

fn wait_for_harbor(
    child: &mut std::process::Child,
    harbor_bin: &str,
    watch_interrupt: bool,
) -> Result<ExitStatus, String> {
    if !watch_interrupt {
        return child
            .wait()
            .map_err(|e| format!("failed waiting for '{harbor_bin}': {e}"));
    }

    #[cfg(unix)]
    {
        let mut forwarded_sig: Option<i32> = None;
        let mut force_killed = false;
        loop {
            match child
                .try_wait()
                .map_err(|e| format!("failed waiting for '{harbor_bin}': {e}"))?
            {
                Some(status) => {
                    if let Some(sig) = forwarded_sig {
                        return Err(format!("batch interrupted by signal {sig}"));
                    }
                    return Ok(status);
                }
                None => {
                    if let Some(sig) = interrupt::signal() {
                        if forwarded_sig.is_none() {
                            interrupt::signal_process_group(child.id(), sig);
                            forwarded_sig = Some(sig);
                        } else if interrupt::force_kill_requested() && !force_killed {
                            interrupt::signal_process_group(child.id(), libc::SIGKILL);
                            force_killed = true;
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
            }
        }
    }

    #[cfg(not(unix))]
    child
        .wait()
        .map_err(|e| format!("failed waiting for '{harbor_bin}': {e}"))
}

fn check_maka_reward(status: ExitStatus, trial: &Value) -> Result<f64, String> {
    if let Some(exc) = trial.get("exception_info").filter(|exc| !exc.is_null()) {
        return Err(format!("harbor trial recorded exception: {exc}"));
    }
    if !status.success() {
        return Err(format!(
            "harbor run failed ({status}) without recording exception_info"
        ));
    }
    extract_valid_reward(trial)
}

fn extract_valid_reward(trial_json: &Value) -> Result<f64, String> {
    if trial_json.get("reward_valid") == Some(&Value::Bool(false)) {
        return Err("harbor trial marked reward_valid=false".into());
    }
    match trial_json["verifier_result"]["rewards"]["reward"].as_f64() {
        Some(reward) if reward.is_finite() => Ok(reward),
        other => Err(format!(
            "verifier did not produce a finite numeric reward: {other:?}"
        )),
    }
}

fn materialize_harbor_plugin(out_dir: &Path) -> Result<PathBuf, String> {
    let plugin_dir = out_dir.join("harbor-plugin");
    std::fs::create_dir_all(&plugin_dir)
        .map_err(|e| format!("failed to create {}: {e}", plugin_dir.display()))?;
    let plugin_file = plugin_dir.join("maka_host_agent.py");
    std::fs::write(&plugin_file, HARBOR_AGENT_PLUGIN_PY)
        .map_err(|e| format!("failed to write {}: {e}", plugin_file.display()))?;
    Ok(plugin_dir)
}

pub(crate) fn prepend_search_path(
    first: &Path,
    existing: Option<&OsStr>,
) -> Result<OsString, String> {
    let mut paths = vec![first.to_path_buf()];
    if let Some(existing) = existing
        && !existing.is_empty()
    {
        paths.extend(std::env::split_paths(existing));
    }
    std::env::join_paths(paths).map_err(|e| format!("failed joining search path: {e}"))
}

fn find_trial_result_json(job_dir: &Path) -> Result<Option<PathBuf>, String> {
    if !job_dir.is_dir() {
        return Ok(None);
    }
    for entry in std::fs::read_dir(job_dir).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_dir() {
            let candidate = path.join("result.json");
            if candidate.is_file() {
                return Ok(Some(candidate));
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_subjects_are_rejected_without_echoing_secrets() {
        let mount = |target| json!({"source": ".", "target": target});
        let harbor = json!({"kind": "harbor", "agent": "pi",
            "provider": "deepseek", "modelId": "deepseek-flash"});
        let maka = json!({"bundleDir": ".", "provider": "deepseek",
            "modelId": "deepseek-chat", "apiKeyEnv": "EVAL_API_KEY"});
        let decision_model = |url, api_key_env| {
            json!({"protocol": "openai_decisions", "url": url, "model": "decision-model",
                "apiKeyEnv": api_key_env, "dynamicEffort": true})
        };
        let secret = "secret-token";
        let mount_cases = [
            (json!([mount("relative")]), "absolute POSIX path"),
            (json!([mount("/opt/../pi")]), "must be normalized"),
            (json!([mount("/logs/foo")]), "is reserved"),
            (
                json!([mount("/opt/pi"), mount("/opt/pi")]),
                "duplicate mount target",
            ),
        ];
        let bad_urls = [
            "https://user:secret-token@example.com/v1",
            "https://example.com/v1?key=secret-token",
            "https://example.com/v1#secret-token",
        ];
        let mut cases = vec![
            (
                &harbor,
                "env",
                json!([format!("HTTP_PROXY=http://{secret}@proxy:7890")]),
                "only host env references",
            ),
            (
                &harbor,
                "env",
                json!(["HTTP_PROXY=${ALL_PROXY}"]),
                "stripped by maka-eval",
            ),
            (&harbor, "kind", json!("unsupported"), "unknown variant"),
            (
                &harbor,
                "kwargs",
                json!({"api_key": secret}),
                "unknown field",
            ),
            (&harbor, "maxTurns", json!(0), "nonzero"),
            (&maka, "apiKeyEnv", json!(secret), "invalid api-key-env"),
            (
                &maka,
                "apiKeyEnv",
                json!("ALL_PROXY"),
                "stripped by maka-eval",
            ),
            (
                &maka,
                "decisionModel",
                decision_model(
                    "https://example.com/v1/decisions?key=secret-token",
                    "EVAL_API_KEY",
                ),
                "decisionModel.url cannot contain",
            ),
            (
                &maka,
                "decisionModel",
                decision_model("https://example.com/v1/decisions", secret),
                "decisionModel: invalid api-key-env",
            ),
        ];
        cases.extend(mount_cases.map(|(value, error)| (&harbor, "mounts", value, error)));
        cases
            .extend(bad_urls.map(|url| (&harbor, "baseUrl", json!(url), "baseUrl cannot contain")));
        for (base, key, value, expected) in cases {
            let mut subject = base.clone();
            subject[key] = value;
            let error = SubjectConfig::deserialize_with_default_kind(subject)
                .map_err(|err| err.to_string())
                .and_then(|mut subject| validate_subject(&mut subject))
                .expect_err(key);
            assert!(!error.contains(secret), "{key} leaked a secret");
            assert!(error.contains(expected), "{key}: {error}");
        }
    }

    #[test]
    fn rfc3339_extracts_harbor_phase_timings() {
        let start = "2026-12-20T19:17:03.418699+08:00";
        for (finish, expected) in [
            ("2026-12-20T11:17:04.418699Z", Some(1000)),
            ("2026-12-20T11:17:03.419198Z", Some(0)),
            ("2026-12-20T11:17:03.419199Z", Some(1)),
            ("2026-12-20T11:17:03.418698Z", None),
        ] {
            let phase = json!({"started_at": start, "finished_at": finish});
            assert_eq!(timing_span_ms(&phase), expected);
        }
    }

    #[test]
    fn harbor_reward_does_not_override_execution_failure_classification() {
        use GuestOutcome::SubjectStopped;
        use Metering::{Complete, LowerBound};

        let timeout = Some("AgentTimeoutError");
        let nonzero = Some("NonZeroAgentExitCodeError");
        let setup = Some("RuntimeError");
        let context = Some("ContextWindowExceededError");
        let refusal = Some("AgentSafetyRefusalError");
        let rate_limit = Some("ApiRateLimitError");
        let pass = (json!(1.0), true);
        let fail = (json!(0.0), true);
        let invalid = (json!(1.0), false);
        let nan = (json!("NaN"), true);
        let complete = |cost_usd| Complete {
            cost_usd: Some(cost_usd),
        };
        let free = Ok((false, complete(0.0)));
        let metered = Ok((false, complete(0.25)));
        let unmetered = Ok((false, LowerBound));
        let stopped = Ok((true, LowerBound));
        let no_evidence = Err("trajectory contains no execution evidence");
        let not_started = Err("failed before execution started");
        let non_finite = Err("did not produce a finite numeric reward");
        let bad_reward = Err("reward_valid=false");
        let failed_setup = Err("nvm install failed");
        let rate_limited = Err("trial recorded exception (ApiRateLimitError)");
        let no_usage = Err("exited non-zero without recording");
        for (agent, exception, started, input, has_trajectory, (reward, valid), expected) in [
            ("nop", None, false, 0, false, &fail, free),
            ("oracle", None, false, 0, false, &fail, free),
            ("nop", None, false, 0, false, &invalid, bad_reward),
            ("aider", None, true, 0, false, &pass, unmetered),
            ("pi", None, true, 0, true, &pass, no_evidence),
            ("pi", setup, false, 0, false, &pass, failed_setup),
            ("pi", rate_limit, true, 0, false, &fail, rate_limited),
            ("pi", nonzero, true, 0, false, &fail, no_usage),
            ("pi", nonzero, false, 100, false, &fail, not_started),
            ("pi", context, true, 0, false, &fail, stopped),
            ("pi", refusal, true, 0, false, &fail, stopped),
            ("pi", None, true, 100, false, &fail, metered),
            ("pi", timeout, true, 100, false, &fail, stopped),
            ("pi", timeout, false, 0, false, &pass, not_started),
            ("pi", timeout, true, 0, false, &nan, non_finite),
        ] {
            let trial = json!({
                "exception_info": exception.map(|kind| json!({"exception_type": kind,
                    "exception_message": (exception == setup).then_some("nvm install failed")})),
                "agent_execution": started.then(|| json!({"started_at": "2026-12-20T11:21:01Z"})),
                "reward_valid": valid,
                "verifier_result": {"rewards": {"reward": reward}}
            });
            let mut evidence = ParsedAtif::default();
            if input > 0 {
                evidence.has_execution_evidence = true;
                evidence.models.input.known = input;
                evidence.models.output.known = 20;
                evidence.models.cost.known_usd = 0.25;
            }
            let outcome = grade_harbor_native(ExitStatus::default(), &trial)
                .and_then(|grade| classify_harbor_native(agent, grade, has_trajectory, evidence));
            let actual = match outcome {
                Err(error) => {
                    let fragment = expected.expect_err(&error);
                    assert!(
                        error.contains(fragment),
                        "expected {fragment:?}, got {error}"
                    );
                    continue;
                }
                Ok(TrialOutcome::Scored {
                    guest,
                    reward: score,
                    metering,
                    models,
                    tool_scope,
                    ..
                }) => {
                    assert_eq!(Some(score), reward.as_f64());
                    assert_eq!(models.input.known, input);
                    assert_eq!((models.calls, tool_scope), (0, None));
                    Ok((matches!(guest, SubjectStopped { .. }), metering))
                }
                Ok(other) => panic!("{trial}: {other:?}"),
            };
            assert_eq!(actual, expected, "{trial}");
        }
    }

    #[test]
    fn native_metering_distinguishes_failed_inferences_from_missing_tool_results() {
        let trial = json!({"verifier_result": {"rewards": {"reward": 0.0}}});
        let settle = |evidence| {
            let grade = grade_harbor_native(ExitStatus::default(), &trial).unwrap();
            classify_harbor_native("pi", grade, true, evidence)
        };
        let trajectory = tempfile::NamedTempFile::new().unwrap();
        let parse = |steps: Value| {
            let wire = json!({"steps": steps});
            std::fs::write(trajectory.path(), wire.to_string()).unwrap();
            crate::atif::parse_artifacts(Some(trajectory.path()), None, None, None).unwrap()
        };
        let failed_step = json!({"source": "agent", "extra": {"stop_reason": "error"}});
        let failed = parse(json!([failed_step]));
        assert_eq!(
            (
                failed.models.calls,
                failed.models.error,
                failed.models.success
            ),
            (1, 1, 0)
        );
        assert!(!failed.has_execution_evidence);
        assert_eq!(
            settle(failed).unwrap_err(),
            "harbor trajectory contains no execution evidence"
        );

        let mut with_tool = failed_step;
        with_tool["tool_calls"] = json!([{"tool_call_id": "run", "function_name": "bash"}]);
        let observed = parse(json!([
            {
                "source": "agent",
                "model_name": "deepseek/deepseek-flash",
                "metrics": {"prompt_tokens": 100, "completion_tokens": 20, "cached_tokens": 0}
            },
            with_tool
        ]));
        assert!(observed.has_execution_evidence);
        assert!(matches!(
            settle(observed).unwrap(),
            TrialOutcome::Scored { metering: Metering::LowerBound, models, tools, .. }
                if models.calls == 2
                    && models.success == 1
                    && models.error == 1
                    && models.input.known == 100
                    && models.output.known == 20
                    && models.input.missing == 1
                    && models.output.missing == 1
                    && tools.unknown == 1
        ));

        let evidence = |models| ParsedAtif {
            steps_observed: 1,
            has_execution_evidence: true,
            has_tool_evidence: true,
            tools: ToolTotals {
                calls: 1,
                unknown: 1,
                ..ToolTotals::default()
            },
            models,
            ..ParsedAtif::default()
        };
        let mut inferred = ModelTotals {
            calls: 1,
            success: 1,
            ..ModelTotals::default()
        };
        inferred.input.known = 100;
        inferred.output.known = 20;
        inferred.cost.known_usd = 0.25;
        assert!(matches!(
            settle(evidence(inferred)).unwrap(),
            TrialOutcome::Scored { metering: Metering::Complete { cost_usd: Some(0.25) }, tools, .. }
                if tools.unknown == 1
        ));
        assert!(matches!(
            settle(evidence(ModelTotals::default())).unwrap(),
            TrialOutcome::Scored { metering: Metering::LowerBound, models, .. } if models.calls == 0
        ));
    }
}
