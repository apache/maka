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
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::io::Read as _;
use std::num::{NonZeroU32, NonZeroUsize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use maka_agent_facts::accounting::{ToolScope, ToolSummary, ToolTotals};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::guest::Metering;
use crate::harbor::{
    HarborRunOptions, MakaSubjectConfig, PhaseTimings, REQUIRED_BUNDLE_BINARIES, SubjectConfig,
    TrialOutcome, interrupt, run_trial, validate_subject, validate_task_toml,
    validate_verifier_env,
};

#[derive(Debug, Clone, clap::Args)]
pub(crate) struct BatchCliOptions {
    #[arg(long = "out")]
    pub out_dir: PathBuf,
    /// Task directory containing task.toml (repeatable).
    #[arg(long = "task", conflicts_with_all = ["resume", "retry_infra"])]
    pub tasks: Vec<PathBuf>,
    /// Parent directory whose child directories contain task.toml (repeatable).
    #[arg(long = "tasks-dir", conflicts_with_all = ["resume", "retry_infra"])]
    pub tasks_dir: Vec<PathBuf>,
    /// JSON array of subjects (Maka bundles and/or built-in Harbor agents).
    #[arg(long, conflicts_with_all = ["resume", "retry_infra", "maka_subject"])]
    pub subjects_file: Option<PathBuf>,
    #[command(flatten)]
    pub subject: Option<MakaSubjectConfig>,
    #[arg(long = "verifier-env", value_name = "KEY[=${HOST_VAR}]", conflicts_with_all = ["resume", "retry_infra"])]
    pub verifier_env: Vec<String>,
    #[arg(long, default_value = "1", conflicts_with_all = ["resume", "retry_infra"])]
    pub repeats: NonZeroU32,
    #[arg(long, default_value = "1")]
    pub concurrency: NonZeroUsize,
    #[arg(long, default_value = "harbor")]
    pub harbor_bin: String,
    /// Pass force_build=true to Harbor for each executed trial.
    #[arg(long)]
    pub force_build: bool,
    /// Resume an existing batch directory by running pending cells only.
    #[arg(long, conflicts_with = "maka_subject")]
    pub resume: bool,
    /// Resume and re-run infra-failed cells (never resamples scored cells).
    #[arg(long, conflicts_with = "maka_subject")]
    pub retry_infra: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlannedTask {
    name: String,
    path: PathBuf,
    task_toml_sha256: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubjectSpec {
    id: String,
    #[serde(
        flatten,
        deserialize_with = "SubjectConfig::deserialize_with_default_kind"
    )]
    config: SubjectConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlannedSubject {
    id: String,
    #[serde(
        flatten,
        deserialize_with = "SubjectConfig::deserialize_with_default_kind"
    )]
    config: SubjectConfig,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    bundle_sha256: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BatchPlan {
    tasks: Vec<PlannedTask>,
    subjects: Vec<PlannedSubject>,
    repeats: NonZeroU32,
    #[serde(default)]
    verifier_env: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CellRecord {
    task: String,
    subject: String,
    repeat: u32,
    attempt: u32,
    wall_duration_ms: u64,
    #[serde(flatten)]
    timings: PhaseTimings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transcript_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trajectory_path: Option<String>,
    outcome: TrialOutcome,
}

struct ScheduledCell {
    slot_idx: usize,
    task_idx: usize,
    subject_idx: usize,
    repeat: u32,
    attempt: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum SubjectToolScope {
    All,
    Provider,
    Cell,
    External,
    Mixed,
}

impl From<ToolScope> for SubjectToolScope {
    fn from(scope: ToolScope) -> Self {
        match scope {
            ToolScope::All => Self::All,
            ToolScope::Provider => Self::Provider,
            ToolScope::Cell => Self::Cell,
            ToolScope::External => Self::External,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct SubjectSummary {
    subject: String,
    total_trials: usize,
    scored_trials: usize,
    infra_failed_trials: usize,
    pending_trials: usize,
    mean_reward: Option<f64>,
    total_steps: u64,
    total_model_calls: u64,
    total_tool_calls: u64,
    tool_scope: Option<SubjectToolScope>,
    provider_tool_calls: Option<u64>,
    cell_tool_calls: Option<u64>,
    known_input_tokens: u64,
    known_cache_tokens: u64,
    known_output_tokens: u64,
    known_reasoning_tokens: u64,
    known_cost_usd: f64,
    complete_cost_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reported_cost_usd: Option<f64>,
    unpriced_trials: usize,
    lower_bound_trials: usize,
    mean_wall_duration_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mean_agent_setup_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mean_agent_execution_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mean_verifier_ms: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    by_tool: Vec<ToolSummary>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct BatchSummary<'a> {
    plan: &'a BatchPlan,
    subjects: Vec<SubjectSummary>,
    trials: Vec<&'a CellRecord>,
}

const BATCH_LOCK_FILE: &str = ".batch.lock";

fn acquire_batch_lock(out_dir: &Path) -> Result<std::fs::File, String> {
    let lock_path = out_dir.join(BATCH_LOCK_FILE);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|e| format!("failed to open {}: {e}", lock_path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(format!(
            "batch output directory {} is locked by another running maka-eval batch process",
            out_dir.display()
        )),
        Err(std::fs::TryLockError::Error(e)) => {
            Err(format!("failed to lock {}: {e}", lock_path.display()))
        }
    }
}

fn check_fresh_out_dir(out_dir: &Path) -> Result<(), String> {
    if out_dir.join("plan.json").exists() {
        return Err(format!(
            "batch output directory {} already contains plan.json; pass --resume or --retry-infra to continue",
            out_dir.display()
        ));
    }
    if !out_dir.exists() {
        return Ok(());
    }
    let not_fresh = || {
        format!(
            "batch output directory {} is not empty (or not a directory); choose a fresh --out directory",
            out_dir.display()
        )
    };
    if !out_dir.is_dir() {
        return Err(not_fresh());
    }
    for entry in std::fs::read_dir(out_dir)
        .map_err(|e| format!("failed to read {}: {e}", out_dir.display()))?
    {
        let entry = entry.map_err(|e| format!("failed to read {}: {e}", out_dir.display()))?;
        if entry.file_name() != OsStr::new(BATCH_LOCK_FILE) {
            return Err(not_fresh());
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScheduleMode {
    Fresh,
    Resume,
    RetryInfra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CellAction {
    Skip,
    Run { attempt: u32 },
}

struct SchedulePlan {
    slots: Vec<Option<CellRecord>>,
    scheduled: Vec<ScheduledCell>,
}

fn parse_cell_record(raw: &str, path: &Path) -> Result<CellRecord, String> {
    // With serde_json's workspace-wide arbitrary_precision feature, the
    // streaming deserializer exposes decimals as maps to tagged enums.
    serde_json::from_str::<serde_json::Value>(raw)
        .and_then(serde_json::from_value::<CellRecord>)
        .map_err(|e| format!("corrupt cell record {}: {e}", path.display()))
}

fn decide_cell_action(existing: Option<&CellRecord>, mode: ScheduleMode) -> CellAction {
    match existing {
        None => CellAction::Run { attempt: 1 },
        Some(record)
            if mode == ScheduleMode::RetryInfra
                && matches!(record.outcome, TrialOutcome::InfraFailed { .. }) =>
        {
            CellAction::Run {
                attempt: record.attempt + 1,
            }
        }
        Some(_) => CellAction::Skip,
    }
}

fn plan_schedule(
    plan: &BatchPlan,
    mode: ScheduleMode,
    out_dir: &Path,
    mut load_cell: impl FnMut(&Path) -> Result<Option<CellRecord>, String>,
) -> Result<SchedulePlan, String> {
    let total_slots = plan
        .tasks
        .len()
        .checked_mul(plan.subjects.len())
        .and_then(|n| n.checked_mul(plan.repeats.get() as usize))
        .ok_or_else(|| "batch matrix size overflows usize".to_owned())?;
    let mut slots = Vec::with_capacity(total_slots);
    let mut scheduled = Vec::new();

    for (task_idx, task) in plan.tasks.iter().enumerate() {
        for repeat in 1..=plan.repeats.get() {
            for (subject_idx, subject) in plan.subjects.iter().enumerate() {
                let path = cell_dir(out_dir, &task.name, &subject.id, repeat).join("cell.json");
                let existing = load_cell(&path)?;
                if let Some(record) = &existing
                    && (record.task != task.name
                        || record.subject != subject.id
                        || record.repeat != repeat)
                {
                    return Err(format!(
                        "cell record {} does not match plan.json",
                        path.display()
                    ));
                }
                if let CellAction::Run { attempt } = decide_cell_action(existing.as_ref(), mode) {
                    scheduled.push(ScheduledCell {
                        slot_idx: slots.len(),
                        task_idx,
                        subject_idx,
                        repeat,
                        attempt,
                    });
                }
                slots.push(existing);
            }
        }
    }

    // Concurrent cold starts for the same task can contend on Harbor's Docker build.
    scheduled.sort_by_key(|c| (c.repeat, c.subject_idx, c.task_idx));
    Ok(SchedulePlan { slots, scheduled })
}

pub(crate) fn run_batch(opts: BatchCliOptions) -> Result<(), String> {
    let mode = if opts.retry_infra {
        ScheduleMode::RetryInfra
    } else if opts.resume {
        ScheduleMode::Resume
    } else {
        ScheduleMode::Fresh
    };
    let resume_mode = mode != ScheduleMode::Fresh;
    let (mut plan, out_dir, _batch_lock) = if resume_mode {
        let missing_plan = || {
            format!(
                "cannot resume: missing plan.json in {}",
                opts.out_dir.display()
            )
        };
        if !opts.out_dir.join("plan.json").exists() && !opts.out_dir.join(BATCH_LOCK_FILE).exists()
        {
            return Err(missing_plan());
        }
        let out_dir = std::fs::canonicalize(&opts.out_dir)
            .map_err(|e| format!("failed to canonicalize out dir: {e}"))?;
        let lock = acquire_batch_lock(&out_dir)?;
        let plan_path = out_dir.join("plan.json");
        let raw = std::fs::read_to_string(&plan_path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                missing_plan()
            } else {
                format!("failed to read {}: {e}", plan_path.display())
            }
        })?;
        let saved: BatchPlan = serde_json::from_str(&raw)
            .map_err(|e| format!("invalid {}: {e}", plan_path.display()))?;
        for task in &saved.tasks {
            validate_safe_segment("task name", &task.name)?;
        }
        for subject in &saved.subjects {
            validate_safe_segment("subject id", &subject.id)?;
        }
        (saved, out_dir, lock)
    } else {
        check_fresh_out_dir(&opts.out_dir)?;
        let mut plan = BatchPlan {
            tasks: resolve_tasks(&opts.tasks, &opts.tasks_dir)?,
            subjects: resolve_subjects(&opts)?,
            repeats: opts.repeats,
            verifier_env: opts.verifier_env.clone(),
        };
        preflight(&mut plan, None)?;

        std::fs::create_dir_all(&opts.out_dir)
            .map_err(|e| format!("failed to create out dir {}: {e}", opts.out_dir.display()))?;
        let out_dir = std::fs::canonicalize(&opts.out_dir)
            .map_err(|e| format!("failed to canonicalize out dir: {e}"))?;
        let lock = acquire_batch_lock(&out_dir)?;
        check_fresh_out_dir(&out_dir)?;
        write_json_atomic(&out_dir.join("plan.json"), &plan, "plan")?;
        (plan, out_dir, lock)
    };

    let SchedulePlan {
        mut slots,
        scheduled,
    } = plan_schedule(
        &plan,
        mode,
        &out_dir,
        |path| match std::fs::read_to_string(path) {
            Ok(raw) => parse_cell_record(&raw, path).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("failed to read {}: {e}", path.display())),
        },
    )?;
    let total_slots = slots.len();

    if !scheduled.is_empty() && resume_mode {
        preflight(&mut plan, Some(&scheduled))?;
    }

    // Guard lives inside `_batch_lock`'s scope so all signaled Harbor children are reaped
    // before the lock file is released.
    let _interrupt_guard = interrupt::Guard::install();

    let total_scheduled = scheduled.len();
    let runner_error = Mutex::new(Option::<String>::None);
    if total_scheduled > 0 {
        eprintln!(
            "maka-eval batch: running {total_scheduled} trial(s) (total matrix {total_slots}, concurrency {})",
            opts.concurrency.get()
        );
        let workers = opts.concurrency.get().min(total_scheduled);
        let queue = Mutex::new(scheduled.into_iter());
        let slots_lock = Mutex::new(&mut slots);
        let completed = AtomicUsize::new(0);
        let stop = AtomicBool::new(false);

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    while !stop.load(Ordering::Relaxed) && interrupt::signal().is_none() {
                        let Some(cell) = queue.lock().unwrap().next() else { break };
                        let slot_idx = cell.slot_idx;
                        match execute_cell(&out_dir, &opts.harbor_bin, opts.force_build, &plan, cell) {
                            Ok(record) => {
                                let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
                                let status = match &record.outcome {
                                    TrialOutcome::Scored { reward, .. } => format!("scored (reward={reward})"),
                                    TrialOutcome::InfraFailed { .. } => "infra_failed".to_owned(),
                                };
                                let timing_note = match record.timings.agent_execution_ms {
                                    Some(exec_ms) => format!("exec {exec_ms} ms / wall {} ms", record.wall_duration_ms),
                                    None => format!("{} ms", record.wall_duration_ms),
                                };
                                eprintln!(
                                    "[{done}/{total_scheduled}] {} / {} r{} (attempt {}) -> {status} ({timing_note})",
                                    record.task, record.subject, record.repeat, record.attempt
                                );
                                slots_lock.lock().unwrap()[slot_idx] = Some(record);
                            }
                            Err(err) => {
                                eprintln!("batch runner error: {err}");
                                stop.store(true, Ordering::Relaxed);
                                let mut guard = runner_error.lock().unwrap();
                                if guard.is_none() {
                                    *guard = Some(err);
                                }
                                break;
                            }
                        }
                    }
                });
            }
        });
    }

    let (summary, paired_csv) = build_reports(&plan, &slots);
    write_json_atomic(&out_dir.join("summary.json"), &summary, "batch summary")?;
    if let Some(csv) = &paired_csv {
        write_atomic(&out_dir.join("paired.csv"), csv.as_bytes())?;
    }

    if let Some(err) = runner_error.into_inner().unwrap() {
        return Err(err);
    }
    if let Some(sig) = interrupt::signal() {
        return Err(format!(
            "batch interrupted by signal {sig}; re-run with --resume"
        ));
    }
    let pending: usize = summary.subjects.iter().map(|s| s.pending_trials).sum();
    if pending > 0 {
        return Err(format!(
            "batch has {pending} pending trial(s) remaining; re-run with --resume"
        ));
    }
    let infra_failed: usize = summary.subjects.iter().map(|s| s.infra_failed_trials).sum();
    if infra_failed > 0 {
        let scored: usize = summary.subjects.iter().map(|s| s.scored_trials).sum();
        return Err(format!(
            "batch finished with {infra_failed} infra-failed trial(s) ({scored} scored / {total_slots} total); re-run with --retry-infra"
        ));
    }
    Ok(())
}

fn relative_artifact_path(out_dir: &Path, path: &Path) -> String {
    path.strip_prefix(out_dir)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn execute_cell(
    out_dir: &Path,
    harbor_bin: &str,
    force_build: bool,
    plan: &BatchPlan,
    cell: ScheduledCell,
) -> Result<CellRecord, String> {
    let task = &plan.tasks[cell.task_idx];
    let subject = &plan.subjects[cell.subject_idx];
    let c_dir = cell_dir(out_dir, &task.name, &subject.id, cell.repeat);
    let log_prefix = format!("harbor-attempt-{}", cell.attempt);
    let run_opts = HarborRunOptions {
        task_path: &task.path,
        out_dir: &c_dir,
        harbor_bin,
        force_build,
        subject: &subject.config,
        verifier_env: &plan.verifier_env,
    };

    let harbor_outcome = run_trial(run_opts, Some(&log_prefix), true)?;
    let relative = |path: Option<&Path>| path.map(|p| relative_artifact_path(out_dir, p));

    let record = CellRecord {
        task: task.name.clone(),
        subject: subject.id.clone(),
        repeat: cell.repeat,
        attempt: cell.attempt,
        wall_duration_ms: harbor_outcome.wall_duration_ms,
        timings: harbor_outcome.timings,
        transcript_path: relative(harbor_outcome.transcript_path.as_deref()),
        trajectory_path: relative(harbor_outcome.trajectory_path.as_deref()),
        outcome: harbor_outcome.outcome,
    };
    write_json_atomic(&c_dir.join("cell.json"), &record, "cell record")?;
    Ok(record)
}

fn resolve_tasks(
    task_paths: &[PathBuf],
    tasks_dirs: &[PathBuf],
) -> Result<Vec<PlannedTask>, String> {
    let mut raw_paths = Vec::new();
    for dir in tasks_dirs {
        let mut discovered = Vec::new();
        for entry in std::fs::read_dir(dir)
            .map_err(|e| format!("failed to read --tasks-dir {}: {e}", dir.display()))?
        {
            let entry = entry.map_err(|e| format!("failed reading {}: {e}", dir.display()))?;
            let path = entry.path();
            if path.is_dir() && path.join("task.toml").is_file() {
                discovered.push((entry.file_name(), path));
            }
        }
        discovered.sort_by(|a, b| a.0.cmp(&b.0));
        if discovered.is_empty() {
            return Err(format!(
                "--tasks-dir {} contains no task subdirectories with task.toml",
                dir.display()
            ));
        }
        raw_paths.extend(discovered.into_iter().map(|(_, path)| path));
    }
    raw_paths.extend(task_paths.iter().cloned());
    if raw_paths.is_empty() {
        return Err("no tasks specified; pass --task or --tasks-dir".into());
    }

    let mut seen_paths = BTreeSet::new();
    let mut seen_names = BTreeMap::<String, PathBuf>::new();
    let mut tasks = Vec::new();
    for raw in raw_paths {
        let canonical = std::fs::canonicalize(&raw)
            .map_err(|e| format!("failed to resolve task path {}: {e}", raw.display()))?;
        if !seen_paths.insert(canonical.clone()) {
            continue;
        }
        let name = canonical
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("task path has non-UTF-8 name: {}", canonical.display()))?
            .to_owned();
        validate_safe_segment("task name", &name)?;
        if let Some(prev) = seen_names.insert(name.to_ascii_lowercase(), canonical.clone()) {
            return Err(format!(
                "duplicate task name '{name}' for {} and {}",
                prev.display(),
                canonical.display()
            ));
        }
        tasks.push(PlannedTask {
            name,
            path: canonical,
            task_toml_sha256: String::new(),
        });
    }
    Ok(tasks)
}

fn resolve_subjects(opts: &BatchCliOptions) -> Result<Vec<PlannedSubject>, String> {
    let subjects = match &opts.subjects_file {
        None => vec![PlannedSubject {
            id: "default".into(),
            config: SubjectConfig::Maka(
                opts.subject
                    .clone()
                    .ok_or("missing --bundle-dir (or --subjects-file)")?,
            ),
            bundle_sha256: BTreeMap::new(),
        }],
        Some(path) => {
            let raw = std::fs::read_to_string(path)
                .map_err(|e| format!("failed to read --subjects-file {}: {e}", path.display()))?;
            let items: Vec<SubjectSpec> = serde_json::from_str(&raw)
                .map_err(|e| format!("invalid --subjects-file {}: {e}", path.display()))?;
            if items.is_empty() {
                return Err(format!(
                    "--subjects-file {} must contain at least one subject",
                    path.display()
                ));
            }
            items
                .into_iter()
                .map(|spec| PlannedSubject {
                    id: spec.id,
                    config: spec.config,
                    bundle_sha256: BTreeMap::new(),
                })
                .collect()
        }
    };

    let mut seen_ids = BTreeSet::new();
    for subject in &subjects {
        validate_safe_segment("subject id", &subject.id)?;
        if !seen_ids.insert(subject.id.to_ascii_lowercase()) {
            return Err(format!("duplicate subject id '{}'", subject.id));
        }
    }
    Ok(subjects)
}

fn preflight(plan: &mut BatchPlan, scheduled: Option<&[ScheduledCell]>) -> Result<(), String> {
    let resume_mode = scheduled.is_some();
    let mut subject_indices = BTreeSet::new();
    let mut task_needs_timeout = BTreeMap::<usize, bool>::new();
    match scheduled {
        None => {
            subject_indices.extend(0..plan.subjects.len());
            let any_native = plan
                .subjects
                .iter()
                .any(|s| s.config.timeout_ms().is_none());
            for task_idx in 0..plan.tasks.len() {
                task_needs_timeout.insert(task_idx, any_native);
            }
        }
        Some(cells) => {
            for cell in cells {
                subject_indices.insert(cell.subject_idx);
                let needs_native = plan.subjects[cell.subject_idx]
                    .config
                    .timeout_ms()
                    .is_none();
                *task_needs_timeout.entry(cell.task_idx).or_insert(false) |= needs_native;
            }
        }
    }
    for idx in subject_indices {
        let subject = &mut plan.subjects[idx];
        validate_subject(&mut subject.config)
            .map_err(|e| format!("subject '{}': {e}", subject.id))?;
        match &subject.config {
            SubjectConfig::Maka(maka) => {
                let actual_bundle = hash_bundle(&maka.bundle_dir)?;
                if resume_mode {
                    verify_bundle_hashes(&subject.id, &subject.bundle_sha256, &actual_bundle)?;
                } else {
                    subject.bundle_sha256 = actual_bundle;
                }
            }
            SubjectConfig::Harbor(_) if resume_mode && !subject.bundle_sha256.is_empty() => {
                return Err(format!(
                    "subject '{}': harbor subject in plan.json has unexpected bundleSha256",
                    subject.id
                ));
            }
            SubjectConfig::Harbor(_) => {}
        }
    }
    for (task_idx, validate_timeout) in task_needs_timeout {
        let task = &mut plan.tasks[task_idx];
        let task_toml = task.path.join("task.toml");
        if !task_toml.is_file() {
            return Err(format!(
                "task directory missing task.toml: {}",
                task.path.display()
            ));
        }
        validate_task_toml(&task_toml, validate_timeout)?;
        let actual_hash = sha256_file(&task_toml)?;
        if resume_mode {
            if task.task_toml_sha256 != actual_hash {
                return Err(format!(
                    "task '{}': task.toml changed since plan.json was created; start a fresh --out directory instead of mixing task inputs",
                    task.name
                ));
            }
        } else {
            task.task_toml_sha256 = actual_hash;
        }
    }
    validate_verifier_env(&plan.verifier_env)
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("failed to open {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 8192];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

fn hash_bundle(bundle_dir: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut digests = BTreeMap::new();
    for bin in REQUIRED_BUNDLE_BINARIES {
        digests.insert(bin.to_owned(), sha256_file(&bundle_dir.join(bin))?);
    }
    Ok(digests)
}

fn verify_bundle_hashes(
    subject_id: &str,
    expected: &BTreeMap<String, String>,
    actual: &BTreeMap<String, String>,
) -> Result<(), String> {
    for bin in REQUIRED_BUNDLE_BINARIES {
        let exp = expected.get(bin).map(String::as_str);
        let act = actual.get(bin).map(String::as_str);
        if exp != act {
            return Err(format!(
                "subject '{subject_id}': bundle binary '{bin}' changed since plan.json was created; start a fresh --out directory instead of mixing builds"
            ));
        }
    }
    if expected.len() != actual.len() {
        return Err(format!(
            "subject '{subject_id}': bundle digest set in plan.json does not match required binaries"
        ));
    }
    Ok(())
}

fn validate_safe_segment(label: &str, value: &str) -> Result<(), String> {
    if value.is_empty()
        || value == "."
        || value == ".."
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(format!(
            "invalid {label} '{value}': expected non-empty ASCII [A-Za-z0-9._-] segment"
        ));
    }
    Ok(())
}

fn cell_dir(out_dir: &Path, task: &str, subject: &str, repeat: u32) -> PathBuf {
    out_dir
        .join("cells")
        .join(task)
        .join(subject)
        .join(format!("r{repeat}"))
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T, label: &str) -> Result<(), String> {
    let encoded = serde_json::to_string_pretty(value)
        .map_err(|e| format!("failed to serialize {label}: {e}"))?;
    write_atomic(path, format!("{encoded}\n").as_bytes())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("artifact");
    let tmp_path = parent.join(format!(".{name}.tmp.{}", Uuid::new_v4()));
    if let Err(err) = std::fs::write(&tmp_path, bytes) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("failed to write {}: {err}", tmp_path.display()));
    }
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to commit {} -> {}: {err}",
            tmp_path.display(),
            path.display()
        ));
    }
    Ok(())
}

fn build_reports<'a>(
    plan: &'a BatchPlan,
    slots: &'a [Option<CellRecord>],
) -> (BatchSummary<'a>, Option<String>) {
    let n_subjects = plan.subjects.len();
    let subjects = plan
        .subjects
        .iter()
        .enumerate()
        .map(|(i, s)| summarize_subject(i, &s.id, n_subjects, slots))
        .collect();
    let summary = BatchSummary {
        plan,
        subjects,
        trials: slots.iter().flatten().collect(),
    };
    let paired_csv = (n_subjects >= 2).then(|| render_paired_csv(plan, slots));
    (summary, paired_csv)
}

#[derive(Default)]
struct ToolTotalsAcc {
    totals: ToolTotals,
    missing_duration: bool,
}

impl ToolTotalsAcc {
    fn merge_totals(&mut self, t: &ToolTotals) {
        let total = &mut self.totals;
        total.calls = total.calls.saturating_add(t.calls);
        total.success = total.success.saturating_add(t.success);
        total.error = total.error.saturating_add(t.error);
        total.unknown = total.unknown.saturating_add(t.unknown);
        total.rejected = total.rejected.saturating_add(t.rejected);
        total.duration_ms += t.duration_ms;
        self.missing_duration |= (t.success > 0 || t.error > 0) && t.mean_latency_ms.is_none();
    }

    fn finish(mut self) -> ToolTotals {
        let settled = self.totals.success.saturating_add(self.totals.error);
        self.totals.mean_latency_ms = (!self.missing_duration && settled > 0)
            .then_some(self.totals.duration_ms / settled as f64);
        self.totals
    }
}

#[derive(Default)]
struct MeanMs {
    sum: u64,
    count: usize,
}

impl MeanMs {
    fn add(&mut self, value: Option<u64>) {
        if let Some(ms) = value {
            self.sum = self.sum.saturating_add(ms);
            self.count += 1;
        }
    }

    fn mean(self) -> Option<f64> {
        (self.count > 0).then_some(self.sum as f64 / self.count as f64)
    }
}

fn summarize_subject(
    subject_idx: usize,
    subject_id: &str,
    num_subjects: usize,
    slots: &[Option<CellRecord>],
) -> SubjectSummary {
    let mut summary = SubjectSummary {
        subject: subject_id.to_owned(),
        ..Default::default()
    };
    let (mut reward_sum, mut complete_cost_sum, mut total_wall_duration_ms) =
        (0.0_f64, 0.0_f64, 0_u64);
    let [mut setup_ms, mut exec_ms, mut verifier_ms] = [(); 3].map(|()| MeanMs::default());
    let mut reported_cost_sum = Some(0.0);
    let mut by_tool_acc = Some(BTreeMap::<&str, ToolTotalsAcc>::new());
    let mut cell_tool_calls = Some(0_u64);

    for slot in slots.iter().skip(subject_idx).step_by(num_subjects) {
        summary.total_trials += 1;
        let Some(record) = slot else {
            summary.pending_trials += 1;
            continue;
        };
        let TrialOutcome::Scored {
            reward,
            steps_observed,
            metering,
            models,
            tools,
            tool_scope,
            cell_tools,
            by_tool,
            reported_cost_usd,
            ..
        } = &record.outcome
        else {
            summary.infra_failed_trials += 1;
            continue;
        };
        summary.scored_trials += 1;
        reward_sum += *reward;
        total_wall_duration_ms = total_wall_duration_ms.saturating_add(record.wall_duration_ms);
        setup_ms.add(record.timings.agent_setup_ms);
        exec_ms.add(record.timings.agent_execution_ms);
        verifier_ms.add(record.timings.verifier_ms);
        summary.total_steps = summary
            .total_steps
            .saturating_add(u64::from(*steps_observed));
        summary.total_model_calls = summary.total_model_calls.saturating_add(models.calls);
        summary.total_tool_calls = summary.total_tool_calls.saturating_add(tools.calls);
        let scope = tool_scope.map(SubjectToolScope::from);
        summary.tool_scope = if summary.scored_trials == 1 || summary.tool_scope == scope {
            scope
        } else {
            Some(SubjectToolScope::Mixed)
        };
        cell_tool_calls = cell_tool_calls
            .zip(cell_tools.as_ref())
            .map(|(sum, cell)| sum.saturating_add(cell.calls));
        summary.known_input_tokens = summary
            .known_input_tokens
            .saturating_add(models.input.known);
        summary.known_cache_tokens = summary
            .known_cache_tokens
            .saturating_add(models.cache_read.known);
        summary.known_output_tokens = summary
            .known_output_tokens
            .saturating_add(models.output.known);
        summary.known_reasoning_tokens = summary
            .known_reasoning_tokens
            .saturating_add(models.reasoning.known);
        summary.known_cost_usd += models.cost.known_usd;
        reported_cost_sum = reported_cost_sum
            .zip(*reported_cost_usd)
            .map(|(sum, cost)| sum + cost);
        match (&mut by_tool_acc, by_tool) {
            (Some(acc), Some(by_tool)) => {
                for item in by_tool {
                    acc.entry(&item.name)
                        .or_default()
                        .merge_totals(&item.totals);
                }
            }
            (_, None) => by_tool_acc = None,
            (None, Some(_)) => {}
        }
        match metering {
            Metering::Complete {
                cost_usd: Some(cost),
            } => complete_cost_sum += *cost,
            Metering::Complete { cost_usd: None } => summary.unpriced_trials += 1,
            Metering::LowerBound => summary.lower_bound_trials += 1,
        }
    }

    if summary.scored_trials == 0 {
        return summary;
    }
    summary.provider_tool_calls = (summary.tool_scope == Some(SubjectToolScope::Provider))
        .then_some(summary.total_tool_calls);
    summary.cell_tool_calls = cell_tool_calls;
    let n = summary.scored_trials as f64;
    summary.mean_reward = Some(reward_sum / n);
    summary.mean_wall_duration_ms = Some(total_wall_duration_ms as f64 / n);
    summary.mean_agent_setup_ms = setup_ms.mean();
    summary.mean_agent_execution_ms = exec_ms.mean();
    summary.mean_verifier_ms = verifier_ms.mean();
    if summary.unpriced_trials == 0 && summary.lower_bound_trials == 0 {
        summary.complete_cost_usd = Some(complete_cost_sum);
    }
    summary.reported_cost_usd = reported_cost_sum;
    if summary.tool_scope != Some(SubjectToolScope::Mixed)
        && let Some(acc) = by_tool_acc
    {
        summary.by_tool = acc
            .into_iter()
            .map(|(name, acc)| ToolSummary {
                name: name.to_owned(),
                totals: acc.finish(),
            })
            .collect();
    }
    summary
}

struct PairedSide {
    status: &'static str,
    reward: Option<f64>,
    cost_usd: Option<f64>,
    wall_ms: Option<u64>,
    timings: PhaseTimings,
}

fn paired_side(record: Option<&CellRecord>) -> PairedSide {
    let (status, reward, cost_usd) = match record.map(|record| &record.outcome) {
        Some(TrialOutcome::Scored {
            reward, metering, ..
        }) => (
            "scored",
            Some(*reward),
            match metering {
                Metering::Complete { cost_usd } => *cost_usd,
                Metering::LowerBound => None,
            },
        ),
        Some(TrialOutcome::InfraFailed { .. }) => ("infra_failed", None, None),
        None => ("pending", None, None),
    };
    PairedSide {
        status,
        reward,
        cost_usd,
        wall_ms: record.map(|record| record.wall_duration_ms),
        timings: record.map(|record| record.timings).unwrap_or_default(),
    }
}

fn opt_str<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(String::new, |v| v.to_string())
}

fn render_paired_csv(plan: &BatchPlan, slots: &[Option<CellRecord>]) -> String {
    let mut out = String::from(
        "baseline,candidate,task,repeat,outcome,baseline_status,candidate_status,baseline_reward,candidate_reward,baseline_cost_usd,candidate_cost_usd,baseline_wall_ms,candidate_wall_ms,baseline_agent_execution_ms,candidate_agent_execution_ms,baseline_agent_setup_ms,candidate_agent_setup_ms,baseline_verifier_ms,candidate_verifier_ms\n",
    );
    let n_subjects = plan.subjects.len();
    let repeats = plan.repeats.get() as usize;
    for (i, base_sub) in plan.subjects.iter().enumerate() {
        for (offset, cand_sub) in plan.subjects[i + 1..].iter().enumerate() {
            let j = i + 1 + offset;
            for (task_idx, task) in plan.tasks.iter().enumerate() {
                for repeat_idx in 0..repeats {
                    let row = &slots[(task_idx * repeats + repeat_idx) * n_subjects..];
                    let b = paired_side(row[i].as_ref());
                    let c = paired_side(row[j].as_ref());
                    let outcome = match (b.reward, c.reward) {
                        (Some(bv), Some(cv)) if cv > bv => "win",
                        (Some(bv), Some(cv)) if cv < bv => "loss",
                        (Some(_), Some(_)) => "tie",
                        _ => "uncomparable",
                    };
                    let _ = writeln!(
                        out,
                        "{},{},{},{},{outcome},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
                        base_sub.id,
                        cand_sub.id,
                        task.name,
                        repeat_idx + 1,
                        b.status,
                        c.status,
                        opt_str(b.reward),
                        opt_str(c.reward),
                        opt_str(b.cost_usd),
                        opt_str(c.cost_usd),
                        opt_str(b.wall_ms),
                        opt_str(c.wall_ms),
                        opt_str(b.timings.agent_execution_ms),
                        opt_str(c.timings.agent_execution_ms),
                        opt_str(b.timings.agent_setup_ms),
                        opt_str(c.timings.agent_setup_ms),
                        opt_str(b.timings.verifier_ms),
                        opt_str(c.timings.verifier_ms),
                    );
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harbor::GuestOutcome;
    use serde_json::{Value, json};

    fn matrix() -> BatchPlan {
        serde_json::from_value(json!({
            "tasks": [{"name": "a", "path": "a", "taskTomlSha256": ""},
                      {"name": "b", "path": "b", "taskTomlSha256": ""}],
            "subjects": [
                {"id": "maka", "bundleDir": "bundle", "provider": "deepseek",
                 "modelId": "deepseek-chat", "apiKeyEnv": "EVAL_API_KEY"},
                {"id": "pi", "kind": "harbor", "agent": "pi"},
            ],
            "repeats": 2,
        }))
        .unwrap()
    }

    const LEGACY_CELL: &str = r#"{
            "task": "a", "subject": "maka", "repeat": 1, "attempt": 1, "wallDurationMs": 100,
            "outcome": {
                "status": "scored", "guestStatus": "completed", "reward": 0.75,
                "stepsObserved": 1, "metering": {"complete": {"costUsd": 0.125}},
                "models": {
                    "calls": 1, "success": 1, "error": 0, "aborted": 0, "unknown": 0, "durationMs": 1.0,
                    "input": {"known": 10, "missing": 0}, "output": {"known": 5, "missing": 0},
                    "cacheRead": {"known": 0, "missing": 0}, "cacheWrite": {"known": 0, "missing": 0},
                    "reasoning": {"known": 0, "missing": 0},
                    "cost": {"knownUsd": 0.125, "unvalued": 0, "unpriced": 0}
                },
                "tools": {"calls": 1, "success": 1, "error": 0, "unknown": 0, "rejected": 0,
                          "durationMs": 1.0, "meanLatencyMs": 1.0}
            }
        }"#;

    fn cell(task: &str, subject: &str, repeat: u32, score: Option<(f64, Metering)>) -> CellRecord {
        let mut record = parse_cell_record(LEGACY_CELL, Path::new("cell.json")).unwrap();
        record.task = task.into();
        record.subject = subject.into();
        record.repeat = repeat;
        match score {
            Some((reward, metering)) => {
                let TrialOutcome::Scored {
                    reward: value,
                    metering: actual,
                    ..
                } = &mut record.outcome
                else {
                    panic!("expected scored fixture")
                };
                *value = reward;
                *actual = metering;
            }
            None => {
                record.outcome = TrialOutcome::InfraFailed {
                    error: "transient".into(),
                }
            }
        }
        record
    }

    #[test]
    fn scheduling_preserves_identity_order_and_scored_attempts() {
        use ScheduleMode::{Fresh, Resume, RetryInfra};
        let plan = matrix();
        let out = Path::new("");
        let mut records = BTreeMap::new();
        let schedule = |mode, records: &BTreeMap<_, CellRecord>| {
            plan_schedule(&plan, mode, out, |p| Ok(records.get(p).cloned())).unwrap()
        };
        let attempts = |plan: &SchedulePlan| -> Vec<_> {
            plan.scheduled
                .iter()
                .map(|c| (c.slot_idx, c.attempt))
                .collect()
        };
        let fresh = schedule(Fresh, &records);
        let order = [0, 4, 1, 5, 2, 6, 3, 7];
        assert_eq!(attempts(&fresh), order.map(|idx| (idx, 1)));
        let path = cell_dir(out, "a", "maka", 1).join("cell.json");
        let expected = format!("cell record {} does not match plan.json", path.display());
        for (task, subject, repeat) in [("b", "maka", 1), ("a", "pi", 1), ("a", "maka", 2)] {
            let wrong = cell(task, subject, repeat, None);
            let result = plan_schedule(&plan, Resume, out, |_| Ok(Some(wrong.clone())));
            assert_eq!(result.err().expect("expected identity mismatch"), expected);
        }

        let stash = |records: &mut BTreeMap<_, _>, c: &ScheduledCell, score, stopped| {
            let task = &plan.tasks[c.task_idx].name;
            let subject = &plan.subjects[c.subject_idx].id;
            let mut entry = cell(task, subject, c.repeat, score);
            entry.attempt = c.attempt;
            if stopped && let TrialOutcome::Scored { guest, .. } = &mut entry.outcome {
                *guest = GuestOutcome::SubjectStopped {
                    stop_reason: "timeout".into(),
                };
            }
            let path = cell_dir(out, task, subject, c.repeat).join("cell.json");
            records.insert(path, entry);
        };
        let complete = Metering::Complete {
            cost_usd: Some(0.01),
        };
        let lower = Metering::LowerBound;
        for (index, c) in fresh.scheduled.iter().take(7).enumerate() {
            let score = (index < 4).then_some((1.0, if index % 2 == 0 { complete } else { lower }));
            stash(&mut records, c, score, (2..4).contains(&index));
        }
        assert_eq!(attempts(&schedule(Resume, &records)), [(7, 1)]);
        for (attempt, last) in [(2, 1), (3, 2)] {
            let retry = schedule(RetryInfra, &records);
            let expected = [(2, attempt), (6, attempt), (3, attempt), (7, last)];
            assert_eq!(attempts(&retry), expected);
            for idx in [0, 4, 1, 5] {
                let record = retry.slots[idx].as_ref().unwrap();
                assert_eq!(record.attempt, 1);
                assert!(matches!(record.outcome, TrialOutcome::Scored { .. }));
            }
            for c in &retry.scheduled {
                stash(&mut records, c, None, false);
            }
            let resumed = schedule(Resume, &records);
            assert!(resumed.scheduled.is_empty() && resumed.slots.iter().all(Option::is_some));
        }
    }

    #[test]
    fn paired_rows_match_both_subject_slots_for_each_task_and_repeat() {
        let plan = matrix();
        let slots = [
            ("a", "maka", 1, 101, Some(0.1)),
            ("a", "pi", 1, 102, Some(0.2)),
            ("a", "maka", 2, 201, Some(0.8)),
            ("a", "pi", 2, 202, Some(0.3)),
            ("b", "maka", 1, 301, Some(0.6)),
            ("b", "pi", 1, 302, Some(0.6)),
            ("b", "maka", 2, 401, Some(0.4)),
            ("b", "pi", 2, 402, None),
        ]
        .map(|(task, subject, repeat, wall_duration_ms, reward)| {
            let score = reward.map(|reward| (reward, Metering::LowerBound));
            Some(CellRecord {
                wall_duration_ms,
                ..cell(task, subject, repeat, score)
            })
        });
        let csv = render_paired_csv(&plan, &slots);
        assert_eq!(
            csv.lines().skip(1).collect::<Vec<_>>(),
            [
                "maka,pi,a,1,win,scored,scored,0.1,0.2,,,101,102,,,,,,",
                "maka,pi,a,2,loss,scored,scored,0.8,0.3,,,201,202,,,,,,",
                "maka,pi,b,1,tie,scored,scored,0.6,0.6,,,301,302,,,,,,",
                "maka,pi,b,2,uncomparable,scored,infra_failed,0.4,,,,401,402,,,,,,",
            ]
        );
    }

    #[test]
    fn legacy_records_without_tool_breakdown_still_contribute_to_totals() {
        let parse = |wire: &str| parse_cell_record(wire, Path::new("cell.json")).unwrap();
        let old = parse(LEGACY_CELL);
        assert_eq!(
            serde_json::to_value(&old).unwrap()["outcome"]["toolScope"],
            "all"
        );
        let mut explicit: Value = serde_json::from_str(LEGACY_CELL).unwrap();
        explicit["repeat"] = json!(2);
        explicit["outcome"]["byTool"] =
            json!([{"name": "read", "totals": explicit["outcome"]["tools"]}]);
        for (scope, expected) in [
            (Value::Null, SubjectToolScope::Mixed),
            (json!("all"), SubjectToolScope::All),
        ] {
            explicit["outcome"]["toolScope"] = scope.clone();
            let new = parse(&explicit.to_string());
            assert_eq!(
                serde_json::to_value(&new).unwrap()["outcome"].get("toolScope"),
                Some(&scope)
            );
            let subject = summarize_subject(0, "maka", 1, &[Some(old.clone()), Some(new)]);
            assert_eq!(subject.tool_scope, Some(expected));
            assert_eq!(subject.total_tool_calls, 2);
            assert!(subject.by_tool.is_empty());
        }
    }

    #[test]
    fn summary_keeps_reward_timing_and_cost_accounting_independent() {
        use ToolScope::{All, Provider};

        let tool = |name: &str, success, error, duration_ms, mean_latency_ms| ToolSummary {
            name: name.into(),
            totals: ToolTotals {
                calls: success + error,
                success,
                error,
                duration_ms,
                mean_latency_ms,
                ..ToolTotals::default()
            },
        };
        let by_trial = [
            vec![
                tool("read", 1, 0, 5.0, Some(5.0)),
                tool("exec", 1, 0, 10.0, Some(10.0)),
            ],
            vec![
                tool("exec", 1, 1, 50.0, Some(25.0)),
                tool("read", 2, 0, 10.0, None),
            ],
            vec![tool("exec", 0, 1, 60.0, Some(60.0))],
        ];
        let merged_tools = [
            tool("exec", 2, 2, 120.0, Some(30.0)),
            tool("read", 3, 0, 15.0, None),
        ];
        let priced = Metering::Complete {
            cost_usd: Some(0.5),
        };
        let unpriced = Metering::Complete { cost_usd: None };
        let mut failed = cell("a", "maka", 4, None);
        failed.timings.agent_setup_ms = Some(999);
        for (meter, reported, counters, complete) in [
            (priced, Some(1.0), (0, 0), Some(1.5)),
            (unpriced, Some(1.0), (1, 0), None),
            (Metering::LowerBound, None, (0, 1), None),
        ] {
            for (scopes, scope, provider_calls) in [
                ([Provider; 3], SubjectToolScope::Provider, Some(7)),
                ([All; 3], SubjectToolScope::All, None),
                ([All, Provider, Provider], SubjectToolScope::Mixed, None),
            ] {
                let cells = [0, 1, 2].map(|i| {
                    let mut record = cell(
                        "a",
                        "maka",
                        i as u32 + 1,
                        Some(([0.25, 0.75, 0.5][i], [priced, priced, meter][i])),
                    );
                    record.timings = PhaseTimings {
                        agent_setup_ms: [Some(30), None, Some(90)][i],
                        agent_execution_ms: Some([100, 220, 400][i]),
                        verifier_ms: Some([50, 80, 170][i]),
                    };
                    let TrialOutcome::Scored {
                        models,
                        tools,
                        tool_scope,
                        by_tool,
                        reported_cost_usd,
                        ..
                    } = &mut record.outcome
                    else {
                        panic!("expected a scored fixture")
                    };
                    models.input.known = [10, 20, 30][i];
                    models.output.known = [2, 4, 8][i];
                    models.cache_read.known = [1, 2, 3][i];
                    models.reasoning.known = [3, 5, 11][i];
                    models.cost.known_usd = [0.125, 0.25, 0.5][i];
                    tools.calls = [2, 4, 1][i];
                    tools.success = [2, 3, 0][i];
                    tools.error = [0, 1, 1][i];
                    tools.duration_ms = [15.0, 60.0, 60.0][i];
                    tools.mean_latency_ms = [Some(7.5), None, Some(60.0)][i];
                    *tool_scope = Some(scopes[i]);
                    *by_tool = Some(by_trial[i].clone());
                    *reported_cost_usd = [Some(0.25), Some(0.5), reported][i];
                    record
                });
                let entries = [&cells[0], &cells[1], &cells[2], &failed];
                for order in [[0, 1, 2, 3], [3, 1, 0, 2]] {
                    let slots = order.map(|i| Some(entries[i].clone()));
                    let sum = summarize_subject(0, "maka", 1, &slots);
                    assert_eq!(sum.scored_trials, 3);
                    assert_eq!(sum.infra_failed_trials, 1);
                    assert_eq!(sum.mean_reward, Some(0.5));
                    assert_eq!((sum.unpriced_trials, sum.lower_bound_trials), counters);
                    assert_eq!(sum.complete_cost_usd, complete);
                    assert_eq!(sum.reported_cost_usd, reported.map(|cost| 0.75 + cost));
                    assert_eq!(sum.known_cost_usd, 0.875);
                    assert_eq!(sum.mean_agent_setup_ms, Some(60.0));
                    assert_eq!(sum.mean_agent_execution_ms, Some(240.0));
                    assert_eq!(sum.mean_verifier_ms, Some(100.0));
                    assert_eq!(sum.known_input_tokens, 60);
                    assert_eq!(sum.known_output_tokens, 14);
                    assert_eq!(sum.known_cache_tokens, 6);
                    assert_eq!(sum.known_reasoning_tokens, 19);
                    assert_eq!(sum.total_model_calls, 3);
                    assert_eq!(sum.total_tool_calls, 7);
                    assert_eq!(sum.tool_scope, Some(scope));
                    assert_eq!(sum.provider_tool_calls, provider_calls);
                    let expected_tools = if scope == SubjectToolScope::Mixed {
                        &[][..]
                    } else {
                        &merged_tools[..]
                    };
                    assert_eq!(sum.by_tool, expected_tools);
                }
            }
        }
    }
}
