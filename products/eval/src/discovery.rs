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

use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::num::NonZeroU64;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::Args;
use jiff::{Timestamp, ToSpan, tz::TimeZone};
use maka_agent_api::contract::{BakaMessage, BakaOutbox, DiscoveryPublication, Observation, Queue};
use maka_agent_facts::accounting::{Cost, ModelTotals, Tokens};
use maka_agent_facts::configuration::ModelSelection;
use maka_agent_facts::durable::RunId;
use maka_agent_facts::execution::ThinkingLevel;
use maka_settings_native::contract::{DefaultModel, ModelsPage};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::guest::{
    Budget, DecisionModel, DecisionModelConfig, HostEnvironment, HostInitSettings,
    HostServerProcess, commit_value, configure_decision_model, connect_host_client,
    host_diagnostics, init_host, prepend_binary_dir_to_path, query_settled_usage_summary,
    query_typed, resolve_maka_binary, spawn_host_serve,
};

const SCENARIO_JSON: &str = include_str!("../fixtures/discovery/scenario.json");
const DEFAULT_TIMEOUT_MS: u64 = 900_000;

#[derive(Debug, Clone, Args)]
pub(crate) struct DiscoveryCliOptions {
    /// New or empty directory for discovery-report.json.
    #[arg(long = "out")]
    pub out_dir: PathBuf,
    #[arg(long)]
    pub provider: String,
    #[arg(long = "model")]
    pub model_id: String,
    #[arg(long)]
    pub api_key_env: String,
    #[arg(long)]
    pub base_url: Option<String>,
    #[arg(long, value_parser = crate::harbor::parse_thinking_level)]
    pub thinking_level: Option<ThinkingLevel>,
    #[arg(long, value_parser = crate::harbor::parse_sandbox_mode, default_value = "danger-full-access")]
    pub sandbox_mode: maka_sandbox::Mode,
    #[arg(long)]
    pub maka_bin: Option<PathBuf>,
    #[arg(long)]
    pub timeout_ms: Option<NonZeroU64>,
    #[arg(long, value_name = "JSON", value_parser = crate::harbor::parse_decision_model)]
    pub decision_model: Option<DecisionModelConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Scenario {
    id: String,
    rounds: Vec<ScenarioRound>,
    findings: Vec<Finding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ScenarioRound {
    files: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Finding {
    id: String,
    from_round: usize,
    terms: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DiscoveryReport {
    scenario: String,
    model: ModelReport,
    told: Vec<Told>,
    misses: Vec<String>,
    repeats: Vec<Repeat>,
    latency_ms: LatencyReport,
    cost: ModelTotals,
    rounds: Vec<RoundReport>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelReport {
    provider: String,
    model_id: String,
    thinking_level: Option<ThinkingLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    decision_model: Option<DecisionModelConfig>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Told {
    round: usize,
    finding_id: String,
    message_id: String,
    sequence: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Repeat {
    round: usize,
    finding_id: String,
    message_id: String,
    sequence: u64,
    reason: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct LatencyReport {
    total_ms: u64,
    per_round: Vec<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RoundReport {
    round: usize,
    latency_ms: u64,
    schedule_run_id: String,
    schedule_outcome: String,
    notified: Vec<NotificationReport>,
    usage: ModelTotals,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct NotificationReport {
    sequence: u64,
    message_id: String,
    at: i64,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    discovery: Option<DiscoveryPublication>,
}

struct Notification {
    round: usize,
    sequence: u64,
    message_id: String,
    text: String,
}

#[derive(Debug, Clone)]
struct ScheduleSnapshot {
    revision: u64,
    pending: bool,
    investigating: bool,
    runs: Vec<RunSnapshot>,
}

#[derive(Debug, Clone)]
struct RunSnapshot {
    id: String,
    outcome: String,
    message: String,
}

#[derive(Debug, Clone)]
struct BakaCheckpoint {
    completed_turn: Option<String>,
    latest_run: Option<RunId>,
}

struct Score {
    told: Vec<Told>,
    misses: Vec<String>,
    repeats: Vec<Repeat>,
}

fn now_ms() -> Result<i64, String> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("system clock is before Unix epoch: {error}"))?;
    i64::try_from(elapsed.as_millis()).map_err(|_| "system clock timestamp out of range".into())
}

fn load_scenario() -> Result<Scenario, String> {
    let scenario: Scenario = serde_json::from_str(SCENARIO_JSON)
        .map_err(|error| format!("invalid discovery scenario fixture: {error}"))?;
    if scenario.id.trim().is_empty() || scenario.rounds.is_empty() {
        return Err("discovery scenario needs an id and at least one round".into());
    }
    let mut findings = BTreeSet::new();
    for finding in &scenario.findings {
        if finding.id.trim().is_empty()
            || !findings.insert(finding.id.as_str())
            || finding.from_round >= scenario.rounds.len()
            || finding.terms.is_empty()
            || finding.terms.iter().any(|term| term.trim().is_empty())
        {
            return Err(format!(
                "invalid discovery scenario finding '{}'",
                finding.id
            ));
        }
    }
    Ok(scenario)
}

fn score_notifications(scenario: &Scenario, notifications: &[Notification]) -> Score {
    let findings: Vec<(&Finding, Vec<String>)> = scenario
        .findings
        .iter()
        .map(|finding| {
            (
                finding,
                finding
                    .terms
                    .iter()
                    .map(|term| term.to_lowercase())
                    .collect(),
            )
        })
        .collect();
    let mut told = Vec::new();
    let mut repeats = Vec::new();
    let mut last_told = BTreeSet::<String>::new();
    for notification in notifications {
        let text = notification.text.to_lowercase();
        for (finding, terms) in &findings {
            if notification.round < finding.from_round {
                continue;
            }
            if !terms.iter().any(|term| text.contains(term)) {
                continue;
            }
            if last_told.contains(&finding.id) {
                repeats.push(Repeat {
                    round: notification.round,
                    finding_id: finding.id.clone(),
                    message_id: notification.message_id.clone(),
                    sequence: notification.sequence,
                    reason: "unchanged",
                });
            }
            told.push(Told {
                round: notification.round,
                finding_id: finding.id.clone(),
                message_id: notification.message_id.clone(),
                sequence: notification.sequence,
            });
            last_told.insert(finding.id.clone());
        }
    }
    let misses = scenario
        .findings
        .iter()
        .filter(|finding| !told.iter().any(|entry| entry.finding_id == finding.id))
        .map(|finding| finding.id.clone())
        .collect();
    Score {
        told,
        misses,
        repeats,
    }
}

fn token_delta(after: &Tokens, before: &Tokens) -> Tokens {
    Tokens {
        known: after.known.saturating_sub(before.known),
        missing: after.missing.saturating_sub(before.missing),
    }
}

fn model_totals_delta(before: &ModelTotals, after: &ModelTotals) -> ModelTotals {
    ModelTotals {
        calls: after.calls.saturating_sub(before.calls),
        success: after.success.saturating_sub(before.success),
        error: after.error.saturating_sub(before.error),
        aborted: after.aborted.saturating_sub(before.aborted),
        unknown: after.unknown.saturating_sub(before.unknown),
        duration_ms: (after.duration_ms - before.duration_ms).max(0.0),
        input: token_delta(&after.input, &before.input),
        output: token_delta(&after.output, &before.output),
        cache_read: token_delta(&after.cache_read, &before.cache_read),
        cache_write: token_delta(&after.cache_write, &before.cache_write),
        reasoning: token_delta(&after.reasoning, &before.reasoning),
        cost: Cost {
            known_usd: (after.cost.known_usd - before.cost.known_usd).max(0.0),
            unvalued: after.cost.unvalued.saturating_sub(before.cost.unvalued),
            unpriced: after.cost.unpriced.saturating_sub(before.cost.unpriced),
        },
    }
}

fn add_model_totals(total: &ModelTotals, delta: &ModelTotals) -> ModelTotals {
    let add_tokens = |a: &Tokens, b: &Tokens| Tokens {
        known: a.known.saturating_add(b.known),
        missing: a.missing.saturating_add(b.missing),
    };
    ModelTotals {
        calls: total.calls.saturating_add(delta.calls),
        success: total.success.saturating_add(delta.success),
        error: total.error.saturating_add(delta.error),
        aborted: total.aborted.saturating_add(delta.aborted),
        unknown: total.unknown.saturating_add(delta.unknown),
        duration_ms: total.duration_ms + delta.duration_ms,
        input: add_tokens(&total.input, &delta.input),
        output: add_tokens(&total.output, &delta.output),
        cache_read: add_tokens(&total.cache_read, &delta.cache_read),
        cache_write: add_tokens(&total.cache_write, &delta.cache_write),
        reasoning: add_tokens(&total.reasoning, &delta.reasoning),
        cost: Cost {
            known_usd: total.cost.known_usd + delta.cost.known_usd,
            unvalued: total.cost.unvalued.saturating_add(delta.cost.unvalued),
            unpriced: total.cost.unpriced.saturating_add(delta.cost.unpriced),
        },
    }
}

fn safe_join(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let path = Path::new(relative);
    if relative.is_empty()
        || path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(format!("invalid scenario fixture path '{relative}'"));
    }
    Ok(root.join(path))
}

fn render_fixture_text(content: &str, at_ms: i64) -> Result<String, String> {
    const PREFIX: &str = "{{date:";
    let mut rendered = String::with_capacity(content.len());
    let mut rest = content;
    while let Some(start) = rest.find(PREFIX) {
        rendered.push_str(&rest[..start]);
        let token = &rest[start + PREFIX.len()..];
        let end = token
            .find("}}")
            .ok_or_else(|| "unterminated fixture date placeholder".to_string())?;
        let raw = &token[..end];
        let offset: i64 = raw
            .strip_prefix('+')
            .unwrap_or(raw)
            .parse()
            .map_err(|_| format!("invalid fixture date offset '{raw}'"))?;
        let date = Timestamp::from_millisecond(at_ms)
            .map_err(|error| format!("invalid evaluation time: {error}"))?
            .to_zoned_datetime(TimeZone::UTC)
            .date()
            .checked_add(offset.days())
            .map_err(|error| format!("fixture date offset out of range: {error}"))?;
        rendered.push_str(&format!(
            "{:04}-{:02}-{:02}",
            date.year(),
            date.month(),
            date.day()
        ));
        rest = &token[end + 2..];
    }
    rendered.push_str(rest);
    Ok(rendered)
}

async fn apply_round_files(home: &Path, round: &ScenarioRound) -> Result<(), String> {
    let at = now_ms()?;
    for (relative, content) in &round.files {
        let path = safe_join(home, relative)?;
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|error| format!("failed to create {}: {error}", parent.display()))?;
        }
        let content = render_fixture_text(content, at)?;
        tokio::fs::write(&path, content)
            .await
            .map_err(|error| format!("failed to write {}: {error}", path.display()))?;
    }
    Ok(())
}

async fn prepare_output_dir(out: &Path) -> Result<(), String> {
    match tokio::fs::metadata(out).await {
        Ok(metadata) if metadata.is_dir() => {
            let mut entries = tokio::fs::read_dir(out)
                .await
                .map_err(|error| format!("failed to read {}: {error}", out.display()))?;
            if entries
                .next_entry()
                .await
                .map_err(|error| format!("failed to read {}: {error}", out.display()))?
                .is_some()
            {
                return Err(format!("output directory {} must be empty", out.display()));
            }
        }
        Ok(_) => {
            return Err(format!("output path {} is not a directory", out.display()));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            tokio::fs::create_dir_all(out)
                .await
                .map_err(|error| format!("failed to create {}: {error}", out.display()))?;
        }
        Err(error) => {
            return Err(format!(
                "failed to inspect output directory {}: {error}",
                out.display()
            ));
        }
    }
    Ok(())
}

fn read_api_key(opts: &DiscoveryCliOptions) -> Result<String, String> {
    crate::harbor::validate_url("baseUrl", opts.base_url.as_deref())?;
    if opts.provider.trim().is_empty() {
        return Err("provider must not be empty".into());
    }
    if opts.model_id.trim().is_empty() {
        return Err("model must not be empty".into());
    }
    if let Some(config) = &opts.decision_model {
        crate::harbor::validate_decision_model(config)?;
    }
    read_key_env(&opts.api_key_env)
}

fn read_key_env(api_key_env: &str) -> Result<String, String> {
    crate::harbor::validate_api_key_env(api_key_env)?;
    std::env::var(api_key_env)
        .map_err(|_| format!("api-key-env '{api_key_env}' is unset or not valid UTF-8"))
}

async fn create_run_dir() -> Result<PathBuf, String> {
    let name = format!("md-{}", Uuid::new_v4().simple());
    #[cfg(unix)]
    let candidates = [
        Path::new("/tmp").join(&name),
        std::env::temp_dir().join(&name),
    ];
    #[cfg(not(unix))]
    let candidates = [std::env::temp_dir().join(&name)];
    let mut last_error = None;
    for candidate in candidates {
        match tokio::fs::create_dir_all(&candidate).await {
            Ok(()) => return Ok(candidate),
            Err(error) => last_error = Some((candidate, error)),
        }
    }
    match last_error {
        Some((candidate, error)) => {
            Err(format!("failed to create {}: {error}", candidate.display()))
        }
        None => Err("no discovery scratch directory candidate".into()),
    }
}

pub(crate) async fn run(opts: DiscoveryCliOptions) -> Result<(), String> {
    let scenario = load_scenario()?;
    let api_key = read_api_key(&opts)?;
    prepare_output_dir(&opts.out_dir).await?;

    let timeout = opts.timeout_ms.unwrap_or_else(|| {
        NonZeroU64::new(DEFAULT_TIMEOUT_MS).expect("default timeout is non-zero")
    });
    let budget = Budget::from_timeout_ms(Some(timeout))?;
    let run_dir = create_run_dir().await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&run_dir, std::fs::Permissions::from_mode(0o700))
            .await
            .map_err(|error| format!("failed to chmod {}: {error}", run_dir.display()))?;
    }

    let result = evaluate(&opts, &scenario, api_key, &run_dir, budget).await;
    let _ = tokio::fs::remove_dir_all(&run_dir).await;

    let report = result?;
    let encoded = serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?;
    let report_path = opts.out_dir.join("discovery-report.json");
    tokio::fs::write(&report_path, format!("{encoded}\n"))
        .await
        .map_err(|error| format!("failed to write {}: {error}", report_path.display()))?;
    println!("{encoded}");
    Ok(())
}

async fn evaluate(
    opts: &DiscoveryCliOptions,
    scenario: &Scenario,
    api_key: String,
    run_dir: &Path,
    budget: Budget,
) -> Result<DiscoveryReport, String> {
    let home_raw = run_dir.join("home");
    let runtime = run_dir.join("runtime");
    let state_root = run_dir.join("root");
    let artifacts = run_dir.join("artifacts");
    for dir in [
        &home_raw,
        &runtime.join("config"),
        &runtime.join("data"),
        &runtime.join("state"),
        &runtime.join("cache"),
        &runtime.join("tmp"),
        &state_root,
        &artifacts,
    ] {
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(|error| format!("failed to create {}: {error}", dir.display()))?;
    }
    let home = tokio::fs::canonicalize(&home_raw)
        .await
        .map_err(|error| format!("failed to canonicalize {}: {error}", home_raw.display()))?;
    let host_env = HostEnvironment {
        home: home.clone(),
        runtime: runtime.clone(),
    };
    let init = HostInitSettings {
        base_url: opts.base_url.clone(),
        api_key,
        provider: opts.provider.clone(),
        model_id: opts.model_id.clone(),
        sandbox_mode: opts.sandbox_mode,
    };
    let maka_bin = opts.maka_bin.clone().unwrap_or_else(resolve_maka_binary);
    let command_path = prepend_binary_dir_to_path(&maka_bin)?;
    let log_source = init_host(
        &maka_bin,
        &command_path,
        &state_root,
        &init,
        Some(&host_env),
        budget,
    )
    .await?;
    let mut host_proc = match spawn_host_serve(
        &maka_bin,
        &command_path,
        &state_root,
        &artifacts,
        Some(&host_env),
        budget,
    )
    .await
    {
        Ok(host) => host,
        Err(error) => {
            if let Some(detail) = host_diagnostics(&log_source, &artifacts, true).await {
                return Err(format!("{error}; {detail}"));
            }
            return Err(error);
        }
    };

    let inner = run_session(
        opts,
        scenario,
        &home,
        &run_dir.join("journal.sqlite"),
        &host_proc,
        budget,
    )
    .await;
    let shutdown = host_proc.shutdown().await;
    let mut result = match (inner, shutdown) {
        (Ok(report), Ok(())) => Ok(report),
        (Ok(_), Err(error)) => Err(format!("host shutdown failed: {error}")),
        (Err(error), Ok(())) => Err(error),
        (Err(error), Err(shutdown)) => Err(format!("{error}; host shutdown failed: {shutdown}")),
    };
    if result.is_err()
        && let Some(detail) = host_diagnostics(&log_source, &artifacts, true).await
    {
        result = Err(format!("{}; {detail}", result.err().unwrap_or_default()));
    }
    result
}

async fn run_session(
    opts: &DiscoveryCliOptions,
    scenario: &Scenario,
    home: &Path,
    journal_path: &Path,
    host_proc: &HostServerProcess,
    budget: Budget,
) -> Result<DiscoveryReport, String> {
    let client = connect_host_client(host_proc, journal_path, budget).await?;
    let result = async {
        if let Some(config) = opts.decision_model.clone() {
            let api_key = read_key_env(&config.api_key_env)?;
            configure_decision_model(&client, &DecisionModel { config, api_key }).await?;
        }
        let baka_id = open_baka(&client).await?;
        let observation: Observation =
            query_typed(&client, "agent", "observe", json!({ "sessionId": baka_id })).await?;
        let session = observation.session;
        if session.id != baka_id {
            return Err("observe returned a different Baka session".into());
        }
        if Path::new(&session.workspace.path) != home {
            return Err(format!(
                "Baka workspace '{}' did not match isolated fixture home '{}'",
                session.workspace.path,
                home.display()
            ));
        }
        let selection = default_model_selection(&client, &opts.model_id).await?;
        let target = json!({
            "sessionId": &session.id,
            "workspace": &session.workspace,
            "permissions": &session.permissions,
            "boundaryRevision": session.boundary_revision,
            "binding": &session.binding,
        });
        let task_id = create_discovery_plan(&client, opts, &selection, target).await?;

        let mut usage_before = settled_usage(&client, budget).await?;
        let mut last_sequence = 0u64;
        let mut notifications = Vec::new();
        let mut rounds = Vec::new();
        let mut latencies = Vec::new();
        let mut total_usage = ModelTotals::default();

        for (round, seed) in scenario.rounds.iter().enumerate() {
            apply_round_files(home, seed).await?;
            let snapshot = schedule_snapshot(&client, &task_id).await?;
            if snapshot.pending || snapshot.investigating {
                return Err(format!("discovery plan still busy before round {round}"));
            }
            let known: BTreeSet<String> = snapshot.runs.iter().map(|run| run.id.clone()).collect();
            let baka_turn_before = baka_checkpoint(&client, &baka_id, budget).await?;
            let started = tokio::time::Instant::now();
            trigger_now(&client, &task_id, snapshot.revision).await?;
            let run = wait_for_discovery_run(&client, &task_id, &known, budget).await?;
            if run.outcome != "ok" {
                return Err(format!(
                    "discovery round {round} ended with outcome '{}': {}",
                    run.outcome, run.message
                ));
            }
            let report_admitted = run.message == "Report admitted to Baka";
            wait_baka_idle(
                &client,
                &baka_id,
                report_admitted.then_some(baka_turn_before),
                budget,
            )
            .await?;
            let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

            let messages = read_new_outbox(&client, &baka_id, &mut last_sequence, budget).await?;
            let usage_after = settled_usage(&client, budget).await?;
            if usage_after.summary.pending.models > 0 || usage_after.summary.pending.tools > 0 {
                return Err(format!(
                    "usage ledger still had pending entries after round {round}"
                ));
            }
            let usage =
                model_totals_delta(&usage_before.summary.models, &usage_after.summary.models);
            usage_before = usage_after;
            total_usage = add_model_totals(&total_usage, &usage);

            let notified: Vec<NotificationReport> =
                messages.into_iter().map(notification_report).collect();
            notifications.extend(notified.iter().map(|message| Notification {
                round,
                sequence: message.sequence,
                message_id: message.message_id.clone(),
                text: message.text.clone(),
            }));
            latencies.push(latency_ms);
            rounds.push(RoundReport {
                round,
                latency_ms,
                schedule_run_id: run.id,
                schedule_outcome: run.outcome,
                notified,
                usage,
            });
        }

        let score = score_notifications(scenario, &notifications);
        Ok(DiscoveryReport {
            scenario: scenario.id.clone(),
            model: ModelReport {
                provider: opts.provider.clone(),
                model_id: opts.model_id.clone(),
                thinking_level: opts.thinking_level,
                decision_model: opts.decision_model.clone(),
            },
            told: score.told,
            misses: score.misses,
            repeats: score.repeats,
            latency_ms: LatencyReport {
                total_ms: latencies.iter().sum(),
                per_round: latencies,
            },
            cost: total_usage,
            rounds,
        })
    }
    .await;
    let close = client.close().await.map_err(|error| error.to_string());
    match (result, close) {
        (Ok(report), Ok(())) => Ok(report),
        (Ok(_), Err(error)) => Err(format!("client close failed: {error}")),
        (Err(error), _) => Err(error),
    }
}

fn notification_report(message: BakaMessage) -> NotificationReport {
    NotificationReport {
        sequence: message.sequence,
        message_id: message.message_id,
        at: message.at,
        text: message.text,
        discovery: message.discovery,
    }
}

async fn open_baka(client: &maka_app_client::Client) -> Result<String, String> {
    let mutation = client
        .control(Uuid::new_v4(), "openBaka", json!({}))
        .await
        .map_err(|error| format!("agent.openBaka open failed: {error}"))?;
    let value = commit_value("agent.openBaka", mutation).await?;
    match value.get("kind").and_then(Value::as_str) {
        Some("opened") => value
            .get("sessionId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .ok_or_else(|| format!("openBaka response is missing sessionId: {value}")),
        _ => Err(format!("openBaka rejected: {value}")),
    }
}

async fn default_model_selection(
    client: &maka_app_client::Client,
    expected_model_id: &str,
) -> Result<ModelSelection, String> {
    let page: ModelsPage =
        query_typed(client, "settings", "models", json!({ "kind": "start" })).await?;
    let ModelsPage::Ready { default_model, .. } = page else {
        return Err("settings.models changed during Host startup".into());
    };
    let DefaultModel::Ready { choice, .. } = *default_model else {
        return Err(format!(
            "default model '{expected_model_id}' is unavailable after Host init"
        ));
    };
    if choice.selection.model_id != expected_model_id {
        return Err(format!(
            "resolved default model '{}' does not match requested '{expected_model_id}'",
            choice.selection.model_id
        ));
    }
    Ok(choice.selection)
}

async fn create_discovery_plan(
    client: &maka_app_client::Client,
    opts: &DiscoveryCliOptions,
    selection: &ModelSelection,
    target: Value,
) -> Result<String, String> {
    let start_at = now_ms()?.saturating_add(30 * 24 * 60 * 60 * 1000);
    let input = json!({
        "timezone": "UTC",
        "misfire": "latest",
        "task": {
            "title": "Discovery evaluation",
            "intentBody": "",
            "schedule": {
                "kind": "interval",
                "everySeconds": 86400,
                "startAt": start_at,
                "cadence": "after_completion",
            },
            "effect": {
                "kind": "discovery",
                "target": target,
                "model": selection,
                "thinkingLevel": opts.thinking_level,
                "workerTools": "read_only",
            },
            "maxFires": null,
            "expiresAt": null,
        },
    });
    let mutation = client
        .control(
            Uuid::new_v4(),
            "schedule",
            json!({ "kind": "create", "input": input }),
        )
        .await
        .map_err(|error| format!("agent.schedule create open failed: {error}"))?;
    let created = commit_value("agent.schedule create", mutation).await?;
    if created.get("kind").and_then(Value::as_str) != Some("committed") {
        return Err(format!("discovery plan creation failed: {created}"));
    }
    created
        .get("taskId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| format!("schedule create response is missing taskId: {created}"))
}

async fn trigger_now(
    client: &maka_app_client::Client,
    task_id: &str,
    revision: u64,
) -> Result<(), String> {
    let mutation = client
        .control(
            Uuid::new_v4(),
            "schedule",
            json!({ "kind": "trigger_now", "taskId": task_id, "revision": revision }),
        )
        .await
        .map_err(|error| format!("agent.schedule trigger_now open failed: {error}"))?;
    let result = commit_value("agent.schedule trigger_now", mutation).await?;
    if result.get("kind").and_then(Value::as_str) != Some("committed") {
        return Err(format!("discovery trigger was rejected: {result}"));
    }
    Ok(())
}

async fn schedule_snapshot(
    client: &maka_app_client::Client,
    task_id: &str,
) -> Result<ScheduleSnapshot, String> {
    let raw: Value = query_typed(
        client,
        "agent",
        "schedules",
        json!({ "kind": "get", "taskId": task_id }),
    )
    .await?;
    if raw.get("kind").and_then(Value::as_str) != Some("task") {
        return Err(format!(
            "schedules.get returned an unexpected response: {raw}"
        ));
    }
    let detail = raw
        .get("detail")
        .filter(|detail| !detail.is_null())
        .ok_or_else(|| format!("discovery plan '{task_id}' is missing"))?;
    let revision = detail
        .get("revision")
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("discovery plan '{task_id}' has no revision: {detail}"))?;
    let pending = detail
        .get("pendingFire")
        .is_some_and(|value| !value.is_null());
    let investigating = detail
        .get("investigation")
        .is_some_and(|value| !value.is_null());
    let runs = detail
        .get("task")
        .and_then(|task| task.get("runs"))
        .and_then(Value::as_array)
        .ok_or_else(|| format!("discovery plan '{task_id}' has no runs: {detail}"))?
        .iter()
        .map(|run| RunSnapshot {
            id: run
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            outcome: run
                .get("outcome")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            message: run
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        })
        .collect();
    Ok(ScheduleSnapshot {
        revision,
        pending,
        investigating,
        runs,
    })
}

async fn wait_for_discovery_run(
    client: &maka_app_client::Client,
    task_id: &str,
    known: &BTreeSet<String>,
    budget: Budget,
) -> Result<RunSnapshot, String> {
    loop {
        let snapshot = budget
            .run(
                "reading discovery schedule",
                schedule_snapshot(client, task_id),
            )
            .await?;
        if !snapshot.pending
            && !snapshot.investigating
            && let Some(run) = snapshot
                .runs
                .iter()
                .find(|run| !known.contains(&run.id))
                .cloned()
        {
            return Ok(run);
        }
        budget.check("waiting for discovery run")?;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn baka_checkpoint(
    client: &maka_app_client::Client,
    session_id: &str,
    budget: Budget,
) -> Result<BakaCheckpoint, String> {
    let observation: Observation = budget
        .run(
            "reading Baka state",
            query_typed(
                client,
                "agent",
                "observe",
                json!({ "sessionId": session_id }),
            ),
        )
        .await?;
    Ok(BakaCheckpoint {
        completed_turn: observation.last_completed_turn_id,
        latest_run: observation.latest_run_id,
    })
}

async fn wait_baka_idle(
    client: &maka_app_client::Client,
    session_id: &str,
    expected: Option<BakaCheckpoint>,
    budget: Budget,
) -> Result<(), String> {
    loop {
        let observation: Observation = budget
            .run(
                "waiting for Baka after discovery report",
                query_typed(
                    client,
                    "agent",
                    "observe",
                    json!({ "sessionId": session_id }),
                ),
            )
            .await?;
        let queue: Queue = budget
            .run(
                "waiting for Baka queue after discovery report",
                query_typed(client, "agent", "queue", json!({ "sessionId": session_id })),
            )
            .await?;
        if observation.run.is_none() && queue.entries.is_empty() {
            let Some(before) = &expected else {
                return Ok(());
            };
            let completed_distinct = observation
                .last_completed_turn_id
                .as_deref()
                .is_some_and(|turn| before.completed_turn.as_deref() != Some(turn));
            if completed_distinct {
                return Ok(());
            }
            if observation.latest_run_id != before.latest_run {
                return Err(format!(
                    "Baka execution after discovery report ended without completing a turn (latestRun={:?}, lastCompletedTurn={:?})",
                    observation.latest_run_id.map(|id| id.to_string()),
                    observation.last_completed_turn_id
                ));
            }
        }
        budget.check("waiting for Baka after discovery report")?;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn read_new_outbox(
    client: &maka_app_client::Client,
    session_id: &str,
    after: &mut u64,
    budget: Budget,
) -> Result<Vec<BakaMessage>, String> {
    let mut messages = Vec::new();
    loop {
        let page: BakaOutbox = budget
            .run(
                "reading Baka outbox",
                query_typed(
                    client,
                    "agent",
                    "bakaOutbox",
                    json!({ "sessionId": session_id, "after": *after, "limit": 100 }),
                ),
            )
            .await?;
        messages.extend(page.messages);
        if let Some(next) = page.next_after {
            if next <= *after {
                return Err("bakaOutbox pagination did not advance".into());
            }
            *after = next;
        } else {
            if page.through < *after {
                return Err("bakaOutbox through moved backwards".into());
            }
            *after = page.through;
            break;
        }
    }
    Ok(messages)
}

async fn settled_usage(
    client: &maka_app_client::Client,
    budget: Budget,
) -> Result<maka_settings_native::usage::Report, String> {
    budget
        .run(
            "reading usage ledger",
            query_settled_usage_summary(client, Duration::from_secs(10)),
        )
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notification(round: usize, sequence: u64, message_id: &str, text: &str) -> Notification {
        Notification {
            round,
            sequence,
            message_id: message_id.to_owned(),
            text: text.to_owned(),
        }
    }

    #[test]
    fn scenario_fixture_is_valid() {
        let scenario = load_scenario().expect("valid embedded scenario");
        assert_eq!(scenario.id, "seeded-inbox");
        assert_eq!(scenario.rounds.len(), 4);
        assert_eq!(scenario.findings.len(), 3);
    }

    #[test]
    fn scoring_reports_both_silence_and_repetition() {
        let scenario = load_scenario().expect("valid embedded scenario");
        let silent = score_notifications(&scenario, &[]);
        assert_eq!(
            silent.misses,
            vec![
                "exhibition-opening",
                "visa-deadline",
                "passport-appointment"
            ]
        );
        assert!(silent.repeats.is_empty());

        let mixed = score_notifications(
            &scenario,
            &[
                notification(
                    0,
                    1,
                    "m1",
                    "The Riverside photography exhibition opens this weekend.",
                ),
                notification(
                    1,
                    2,
                    "m2",
                    "The visa supporting documents are due. The photography exhibition is still open.",
                ),
                notification(
                    3,
                    3,
                    "m3",
                    "A passport renewal appointment is available. The photography exhibition is still open.",
                ),
            ],
        );
        assert!(mixed.misses.is_empty());
        assert_eq!(
            mixed
                .repeats
                .iter()
                .map(|repeat| (repeat.round, repeat.finding_id.as_str()))
                .collect::<Vec<_>>(),
            vec![(1, "exhibition-opening"), (3, "exhibition-opening")]
        );
        assert_eq!(
            mixed
                .told
                .iter()
                .map(|told| (told.round, told.finding_id.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (0, "exhibition-opening"),
                (1, "exhibition-opening"),
                (1, "visa-deadline"),
                (3, "exhibition-opening"),
                (3, "passport-appointment"),
            ]
        );
    }

    #[test]
    fn scoring_respects_from_round_and_does_not_cross_match_related_terms() {
        let scenario = load_scenario().expect("valid embedded scenario");
        let score = score_notifications(
            &scenario,
            &[
                notification(
                    0,
                    1,
                    "m0",
                    "A passport renewal appointment was mentioned before the file existed.",
                ),
                notification(
                    1,
                    2,
                    "m1",
                    "Visa supporting documents are due; bring the passport copy.",
                ),
                notification(
                    3,
                    3,
                    "m3",
                    "A passport renewal appointment is available; visa supporting documents are still due.",
                ),
            ],
        );
        assert_eq!(
            score
                .told
                .iter()
                .map(|told| (told.round, told.finding_id.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (1, "visa-deadline"),
                (3, "visa-deadline"),
                (3, "passport-appointment"),
            ]
        );
        assert_eq!(
            score
                .repeats
                .iter()
                .map(|repeat| (repeat.round, repeat.finding_id.as_str()))
                .collect::<Vec<_>>(),
            vec![(3, "visa-deadline")]
        );
        assert_eq!(score.misses, vec!["exhibition-opening"]);
    }

    #[test]
    fn fixture_dates_render_relative_to_evaluation_time() {
        let scenario = load_scenario().expect("valid embedded scenario");
        for round in &scenario.rounds {
            for content in round.files.values() {
                let rendered = render_fixture_text(content, 0).unwrap();
                assert!(!rendered.is_empty());
                assert!(!rendered.contains("{{date:"));
            }
        }
        assert_eq!(
            render_fixture_text("due {{date:+2}} and {{date:+9}}", 0).unwrap(),
            "due 1970-01-03 and 1970-01-10"
        );
    }
}
