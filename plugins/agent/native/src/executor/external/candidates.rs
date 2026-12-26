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
use futures_util::stream::{self, StreamExt};
use maka_agent_api::{executor::CustomAcpAgent, external::ExternalAcpCandidate};
use std::{
    collections::HashSet,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::sync::{Mutex, watch};

const PROBE_CONCURRENCY: usize = 4;

struct KnownAgent {
    name: &'static str,
    binary: &'static str,
    args: &'static [&'static str],
    confirm_origin: Option<fn(&Path) -> bool>,
}

const fn known(
    name: &'static str,
    binary: &'static str,
    args: &'static [&'static str],
) -> KnownAgent {
    KnownAgent {
        name,
        binary,
        args,
        confirm_origin: None,
    }
}

/// Cursor installs a generic `agent` alias alongside `cursor-agent`; require a
/// Cursor-owned ancestor directory before probing so unrelated `agent` binaries
/// are never executed.
fn is_cursor_origin(canonical: &Path) -> bool {
    canonical.ancestors().skip(1).any(|ancestor| {
        ancestor
            .file_name()
            .map(|name| {
                let name = name.to_string_lossy().to_lowercase();
                name == "cursor"
                    || name == "@cursor"
                    || name.starts_with("cursor.")
                    || name.starts_with("cursor-")
            })
            .unwrap_or(false)
    })
}

#[rustfmt::skip]
const KNOWN_AGENTS: &[KnownAgent] = &[
    known("Gemini CLI", "gemini", &["--acp"]),
    known("Claude Agent", "claude-agent-acp", &[]),
    known("Claude Code ACP", "claude-code-acp", &[]),
    known("Codex ACP", "codex-acp", &[]),
    known("Antigravity", "agy", &["acp"]),
    known("DeepSeek Harness", "dsh", &["--profile", "acp"]),
    known("GitHub Copilot", "copilot", &["--acp"]),
    known("OpenCode", "opencode", &["acp"]),
    known("Qwen Code", "qwen", &["--acp"]),
    known("Kimi", "kimi", &["acp"]),
    known("Cursor", "cursor-agent", &["acp"]),
    KnownAgent {
        name: "Cursor",
        binary: "agent",
        args: &["acp"],
        confirm_origin: Some(is_cursor_origin),
    },
    known("Auggie CLI", "auggie", &["--acp"]),
    known("Factory Droid", "droid", &["exec", "--output-format", "acp-daemon"]),
    known("Mistral Vibe", "vibe-acp", &[]),
    known("goose", "goose", &["acp"]),
    known("Cline", "cline", &["--acp"]),
    known("Kilo", "kilo", &["acp"]),
    known("Amp", "amp-acp", &[]),
    known("Autohand Code", "autohand", &["--acp"]),
    known("Qoder CLI", "qodercli", &["--acp"]),
    known("Qoder", "qoder", &["--acp"]),
    known("Qoder (CN)", "qodercn", &["--acp"]),
    known("Codebuddy Code", "codebuddy", &["--acp"]),
    known("Kiro CLI", "kiro-cli", &["acp"]),
    known("DeepAgents", "deepagents-acp", &[]),
    known("pi ACP", "pi-acp", &[]),
    known("GLM Agent", "glm-acp-agent", &[]),
    known("MiniMax Code", "code-acp", &["acp"]),
];

struct Detected {
    name: String,
    executable: String,
    args: Vec<String>,
    canonical_target: PathBuf,
    logical_args: Vec<String>,
}

impl Detected {
    fn candidate(&self) -> ExternalAcpCandidate {
        ExternalAcpCandidate {
            name: self.name.clone(),
            executable: self.executable.clone(),
            args: self.args.clone(),
            configured: false,
            configured_id: None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct AcpProbeOutcome {
    pub(crate) candidates: Vec<ExternalAcpCandidate>,
    pub(crate) cleanup_unconfirmed: bool,
    pub(crate) error: Option<String>,
}

pub(crate) type AcpProbeSlot = Arc<Mutex<Option<Arc<AcpProbe>>>>;

pub(crate) struct AcpProbe {
    generation: u64,
    cancellation: CancellationToken,
    waiters: AtomicUsize,
    result: watch::Receiver<Option<AcpProbeOutcome>>,
}

impl AcpProbe {
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancellation.is_cancelled()
    }
}

async fn wait_probe_result(
    result: &mut watch::Receiver<Option<AcpProbeOutcome>>,
) -> AcpProbeOutcome {
    loop {
        if let Some(outcome) = result.borrow_and_update().clone() {
            return outcome;
        }
        if result.changed().await.is_err() {
            return AcpProbeOutcome {
                error: Some("ACP candidate verification stopped".into()),
                ..Default::default()
            };
        }
    }
}

pub(crate) struct AcpProbeWaiter {
    probe: Arc<AcpProbe>,
    waiting: bool,
}

impl AcpProbeWaiter {
    fn new(probe: Arc<AcpProbe>) -> Self {
        Self {
            probe,
            waiting: true,
        }
    }

    pub(crate) fn try_join(probe: Arc<AcpProbe>) -> Option<Self> {
        if probe.is_cancelled() {
            return None;
        }
        probe
            .waiters
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count > 0).then_some(count + 1)
            })
            .ok()
            .map(|_| Self::new(probe))
    }

    fn release(&mut self) -> bool {
        if !self.waiting {
            return false;
        }
        self.waiting = false;
        if self.probe.waiters.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.probe.cancellation.cancel();
            return true;
        }
        false
    }

    pub(crate) async fn wait(
        mut self,
        cancellation: &CancellationToken,
    ) -> Result<AcpProbeOutcome, String> {
        let mut result = self.probe.result.clone();
        tokio::select! {
            biased;
            () = cancellation.cancelled() => {
                if self.release() {
                    // The last waiter owns the shared run's cleanup: wait for
                    // its outcome so an unconfirmed cleanup still reaches the
                    // host's resource ticket instead of being detached.
                    let outcome = wait_probe_result(&mut result).await;
                    if outcome.cleanup_unconfirmed {
                        return Ok(outcome);
                    }
                }
                Err(Error::Cancelled.to_string())
            }
            outcome = wait_probe_result(&mut result) => Ok(outcome),
        }
    }
}

impl Drop for AcpProbeWaiter {
    fn drop(&mut self) {
        self.release();
    }
}

/// The task clears its own slot on completion so a dropped waiter cannot
/// leave a stale flight behind.
pub(crate) fn start_acp_probe(
    slot: &AcpProbeSlot,
    generation: u64,
    cwd: String,
    cancellation: CancellationToken,
) -> (Arc<AcpProbe>, AcpProbeWaiter) {
    let (sender, result) = watch::channel::<Option<AcpProbeOutcome>>(None);
    let probe = Arc::new(AcpProbe {
        generation,
        cancellation: cancellation.clone(),
        waiters: AtomicUsize::new(1),
        result,
    });
    let waiter = AcpProbeWaiter::new(probe.clone());
    let slot = slot.clone();
    tokio::spawn(async move {
        let outcome = verified_candidates(cwd, cancellation).await;
        {
            let mut current = slot.lock().await;
            if current
                .as_ref()
                .is_some_and(|active| active.generation == generation)
            {
                *current = None;
            }
        }
        let _ = sender.send(Some(outcome));
    });
    (probe, waiter)
}

pub(crate) async fn acp_candidates(
    cwd: String,
    cancellation: CancellationToken,
) -> Result<Vec<ExternalAcpCandidate>, Error> {
    let search = search_paths().await.0;
    discover_in(KNOWN_AGENTS, &cwd, &search, &cancellation).await
}

pub(crate) async fn verified_candidates(
    cwd: String,
    cancellation: CancellationToken,
) -> AcpProbeOutcome {
    let (search_path, runtime_path) = search_paths().await;
    verify_in(
        KNOWN_AGENTS,
        &cwd,
        &search_path,
        &runtime_path,
        cancellation,
    )
    .await
}

async fn canonical_identity(executable: &str, cwd: &str) -> Option<PathBuf> {
    let command = NativeCommand {
        executable: executable.to_owned(),
        args: Vec::new(),
        env: BTreeMap::new(),
    };
    let path = match runtime::locate(&command, cwd).await {
        Some(located) => located.identity,
        None => {
            let raw = Path::new(executable);
            if !raw.is_absolute() {
                return None;
            }
            raw.to_path_buf()
        }
    };
    tokio::fs::canonicalize(&path).await.ok()
}

pub(crate) async fn mark_configured(
    candidates: &mut [ExternalAcpCandidate],
    configured: &BTreeMap<String, CustomAcpAgent>,
    cwd: &str,
) {
    let mut entries = Vec::with_capacity(configured.len());
    for (id, agent) in configured {
        let canonical = match runtime::locate(&agent.as_command(), cwd).await {
            Some(located) => Some(
                tokio::fs::canonicalize(&located.identity)
                    .await
                    .unwrap_or(located.identity),
            ),
            None => {
                let raw = Path::new(&agent.executable);
                if raw.is_absolute() {
                    tokio::fs::canonicalize(raw).await.ok()
                } else {
                    None
                }
            }
        };
        entries.push((id.as_str(), agent, canonical));
    }
    for candidate in candidates {
        let candidate_canonical = canonical_identity(&candidate.executable, cwd).await;
        let mut matched: Option<(&str, bool)> = None;
        for &(id, agent, ref configured_canonical) in &entries {
            if agent.args != candidate.args {
                continue;
            }
            // When both sides resolve to canonical files, trust that comparison
            // instead of falling back to a bare basename match.
            let same_exec = match (
                candidate_canonical.as_deref(),
                configured_canonical.as_deref(),
            ) {
                (Some(cand), Some(conf)) => cand == conf,
                _ => same_configured_executable(&candidate.executable, &agent.executable),
            };
            if !same_exec {
                continue;
            }
            match matched {
                None => matched = Some((id, agent.enabled)),
                Some((_, false)) if agent.enabled => matched = Some((id, true)),
                _ => {}
            }
        }
        if let Some((id, _)) = matched {
            candidate.configured = true;
            candidate.configured_id = Some(id.to_owned());
        }
    }
}

fn same_configured_executable(candidate: &str, configured: &str) -> bool {
    let normalize = |value: &str| {
        let value = value.trim().replace('\\', "/");
        if cfg!(windows) {
            value.to_ascii_lowercase()
        } else {
            value
        }
    };
    let candidate = normalize(candidate);
    let configured = normalize(configured);
    if candidate == configured {
        return true;
    }
    if configured.contains('/') {
        return false;
    }
    let Some(name) = Path::new(&candidate).file_name().and_then(OsStr::to_str) else {
        return false;
    };
    if name == configured {
        return true;
    }
    cfg!(windows)
        && Path::new(name)
            .file_stem()
            .and_then(OsStr::to_str)
            .is_some_and(|stem| stem == configured)
}

async fn detect_all(
    catalog: &[KnownAgent],
    cwd: &str,
    search_path: &OsStr,
    cancellation: &CancellationToken,
) -> Result<Vec<Detected>, Error> {
    if cancellation.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let mut detected = Vec::new();
    let mut seen: HashSet<(PathBuf, Vec<String>)> = HashSet::new();
    for agent in catalog {
        if cancellation.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if let Some(entry) = detect(agent, cwd, search_path).await
            && seen.insert((entry.canonical_target.clone(), entry.logical_args.clone()))
        {
            detected.push(entry);
        }
    }
    Ok(detected)
}

async fn discover_in(
    catalog: &[KnownAgent],
    cwd: &str,
    search_path: &OsStr,
    cancellation: &CancellationToken,
) -> Result<Vec<ExternalAcpCandidate>, Error> {
    Ok(detect_all(catalog, cwd, search_path, cancellation)
        .await?
        .iter()
        .map(Detected::candidate)
        .collect())
}

async fn verify_in(
    catalog: &[KnownAgent],
    cwd: &str,
    search_path: &OsStr,
    runtime_path: &OsStr,
    cancellation: CancellationToken,
) -> AcpProbeOutcome {
    let detected = match detect_all(catalog, cwd, search_path, &cancellation).await {
        Ok(detected) => detected,
        Err(error) => {
            return AcpProbeOutcome {
                error: Some(error.to_string()),
                ..Default::default()
            };
        }
    };
    let results = stream::iter(detected.into_iter().enumerate())
        .map(|(index, entry)| {
            let cancellation = cancellation.clone();
            let runtime_path = runtime_path.to_owned();
            let cwd = cwd.to_owned();
            async move {
                let config = probe_config(&entry, &runtime_path);
                let verified = custom_acp::probe(&config, &cwd, cancellation).await;
                (index, entry, verified)
            }
        })
        .buffer_unordered(PROBE_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;
    collect_probe_results(results)
}

fn collect_probe_results(results: Vec<(usize, Detected, Result<bool, Error>)>) -> AcpProbeOutcome {
    let mut results = results;
    results.sort_by_key(|(index, _, _)| *index);
    let mut outcome = AcpProbeOutcome::default();
    let mut cancelled = false;
    for (_, entry, verified) in results {
        match verified {
            Ok(true) => outcome.candidates.push(entry.candidate()),
            Ok(false) => {}
            Err(Error::CleanupUnconfirmed) => {
                tracing::warn!(agent = %entry.name, "ACP candidate probe cleanup is unconfirmed");
                outcome.cleanup_unconfirmed = true;
            }
            Err(Error::Cancelled) => cancelled = true,
            Err(error) => {
                if outcome.error.is_none() {
                    outcome.error = Some(error.to_string());
                }
            }
        }
    }
    if outcome.error.is_none() && cancelled {
        outcome.error = Some(Error::Cancelled.to_string());
    }
    outcome
}

async fn detect(agent: &KnownAgent, cwd: &str, search_path: &OsStr) -> Option<Detected> {
    let config = NativeCommand {
        executable: agent.binary.to_owned(),
        args: agent.args.iter().map(|arg| (*arg).to_owned()).collect(),
        env: BTreeMap::from([(
            "PATH".to_owned(),
            search_path.to_string_lossy().into_owned(),
        )]),
    };
    let located = runtime::locate(&config, cwd).await?;
    let canonical_target = tokio::fs::canonicalize(&located.identity)
        .await
        .unwrap_or(located.identity);
    if let Some(confirm) = agent.confirm_origin
        && !confirm(&canonical_target)
    {
        return None;
    }
    let args = config.args.clone();
    Some(Detected {
        name: agent.name.to_owned(),
        executable: located.launcher.to_string_lossy().into_owned(),
        args: args.clone(),
        canonical_target,
        logical_args: args,
    })
}

fn probe_config(entry: &Detected, runtime_path: &OsStr) -> NativeCommand {
    NativeCommand {
        executable: entry.executable.clone(),
        args: entry.args.clone(),
        env: BTreeMap::from([(
            "PATH".to_owned(),
            runtime_path.to_string_lossy().into_owned(),
        )]),
    }
}

async fn search_paths() -> (OsString, OsString) {
    let runtime = runtime_search_path(std::env::var_os("PATH"));
    let mut discovery = runtime.clone();
    for dir in common_bin_dirs() {
        if dir.as_os_str().is_empty() || !dir.is_absolute() || discovery.contains(&dir) {
            continue;
        }
        if tokio::fs::metadata(&dir)
            .await
            .is_ok_and(|metadata| metadata.is_dir())
        {
            discovery.push(dir);
        }
    }
    (join_paths(discovery), join_paths(runtime))
}

fn runtime_search_path(path: Option<OsString>) -> Vec<PathBuf> {
    path.map(|path| std::env::split_paths(&path).collect::<Vec<PathBuf>>())
        .unwrap_or_default()
        .into_iter()
        .filter(|dir| !dir.as_os_str().is_empty() && dir.is_absolute())
        .collect()
}

fn join_paths(dirs: Vec<PathBuf>) -> OsString {
    std::env::join_paths(dirs).unwrap_or_default()
}

fn common_bin_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    common_bin_dirs_for(home.as_deref())
}

fn common_bin_dirs_for(home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = home {
        for relative in [
            ".local/bin",
            ".npm-global/bin",
            ".cargo/bin",
            ".bun/bin",
            ".volta/bin",
            ".kimi-code/bin",
            ".codebuddy/bin",
            ".gemini/antigravity/bin",
            "bin",
        ] {
            dirs.push(home.join(relative));
        }
    }
    if let Some(prefix) = std::env::var_os("NPM_CONFIG_PREFIX") {
        let prefix = PathBuf::from(prefix);
        dirs.push(if cfg!(windows) {
            prefix
        } else {
            prefix.join("bin")
        });
    }
    if let Some(dir) = std::env::var_os("PNPM_HOME") {
        dirs.push(PathBuf::from(dir));
    }
    if let Some(dir) = std::env::var_os("CARGO_HOME") {
        dirs.push(PathBuf::from(dir).join("bin"));
    }
    if let Some(dir) = std::env::var_os("BUN_INSTALL") {
        dirs.push(PathBuf::from(dir).join("bin"));
    }
    if let Some(dir) = std::env::var_os("VOLTA_HOME") {
        dirs.push(PathBuf::from(dir).join("bin"));
    }
    if let Some(dir) = std::env::var_os("NVM_BIN") {
        dirs.push(PathBuf::from(dir));
    }
    if let Some(dir) = std::env::var_os("FNM_MULTISHELL_PATH") {
        dirs.push(PathBuf::from(dir));
    }
    #[cfg(target_os = "macos")]
    {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
        if let Some(home) = home {
            dirs.push(home.join("Library/pnpm"));
        }
    }
    #[cfg(target_os = "linux")]
    {
        dirs.push(PathBuf::from("/usr/local/bin"));
        dirs.push(PathBuf::from("/home/linuxbrew/.linuxbrew/bin"));
        if let Some(home) = home {
            dirs.push(home.join(".local/share/pnpm"));
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            dirs.push(PathBuf::from(appdata).join("npm"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(PathBuf::from(local).join("pnpm"));
        }
    }
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn write_executable(path: &Path, contents: &str) {
        std::fs::write(path, contents).expect("write executable");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(path, permissions).expect("chmod");
        }
    }

    fn detected(name: &str) -> Detected {
        Detected {
            name: name.to_owned(),
            executable: format!("/bin/{name}"),
            args: Vec::new(),
            canonical_target: PathBuf::from(format!("/bin/{name}")),
            logical_args: Vec::new(),
        }
    }

    #[test]
    fn catalog_includes_claude_code_acp() {
        assert!(
            KNOWN_AGENTS
                .iter()
                .any(|agent| agent.binary == "claude-code-acp")
        );
    }

    #[test]
    fn runtime_search_path_drops_relative_and_empty_entries() {
        let dir = TempDir::new().expect("temp dir");
        let absolute = dir.path().to_path_buf();
        let path =
            std::env::join_paths([PathBuf::from("relative"), absolute.clone(), PathBuf::new()])
                .expect("join path");
        assert_eq!(runtime_search_path(Some(path)), vec![absolute]);
        assert!(runtime_search_path(None).is_empty());
    }

    #[test]
    fn cleanup_unconfirmed_is_reported_alongside_healthy_candidates() {
        let results = vec![
            (1, detected("broken"), Err(Error::CleanupUnconfirmed)),
            (0, detected("healthy"), Ok(true)),
            (2, detected("plain"), Ok(false)),
        ];
        let outcome = collect_probe_results(results);
        assert_eq!(outcome.candidates, vec![detected("healthy").candidate()]);
        assert!(outcome.cleanup_unconfirmed);
        assert!(outcome.error.is_none());
    }

    #[test]
    fn cleanup_unconfirmed_is_not_lost_to_another_error_or_cancellation() {
        let results = vec![
            (0, detected("healthy"), Ok(true)),
            (1, detected("broken"), Err(Error::CleanupUnconfirmed)),
            (2, detected("failed"), Err(Error::Provider("boom".into()))),
            (3, detected("cancelled"), Err(Error::Cancelled)),
        ];
        let outcome = collect_probe_results(results);
        assert_eq!(outcome.candidates, vec![detected("healthy").candidate()]);
        assert!(outcome.cleanup_unconfirmed);
        assert!(outcome.error.is_some());
    }

    #[test]
    fn cancellation_without_cleanup_failure_fails_discovery() {
        let results = vec![
            (0, detected("healthy"), Ok(true)),
            (1, detected("cancelled"), Err(Error::Cancelled)),
        ];
        let outcome = collect_probe_results(results);
        assert_eq!(
            outcome.error.as_deref(),
            Some("execution cancelled by caller")
        );
    }

    #[test]
    fn probe_config_sets_the_filtered_runtime_path_even_when_empty() {
        let entry = detected("probe");
        let config = probe_config(&entry, OsStr::new(""));
        assert_eq!(config.env.get("PATH").map(String::as_str), Some(""));
    }

    #[tokio::test]
    async fn shared_probe_cancels_only_when_its_last_waiter_leaves() {
        let (sender, result) = watch::channel::<Option<AcpProbeOutcome>>(None);
        let probe = Arc::new(AcpProbe {
            generation: 1,
            cancellation: CancellationToken::new(),
            waiters: AtomicUsize::new(1),
            result,
        });
        let first_cancel = CancellationToken::new();
        let second_cancel = CancellationToken::new();
        let first = {
            let waiter = AcpProbeWaiter::new(probe.clone());
            let cancellation = first_cancel.clone();
            tokio::spawn(async move { waiter.wait(&cancellation).await })
        };
        let second = {
            let waiter = AcpProbeWaiter::try_join(probe.clone()).expect("second waiter");
            let cancellation = second_cancel.clone();
            tokio::spawn(async move { waiter.wait(&cancellation).await })
        };
        while probe.waiters.load(Ordering::Acquire) < 2 {
            tokio::task::yield_now().await;
        }
        first_cancel.cancel();
        assert!(first.await.expect("joined").is_err());
        assert!(!probe.cancellation.is_cancelled());
        second_cancel.cancel();
        while !probe.cancellation.is_cancelled() {
            tokio::task::yield_now().await;
        }
        sender
            .send(Some(AcpProbeOutcome::default()))
            .expect("send outcome");
        assert!(second.await.expect("joined").is_err());
    }

    #[tokio::test]
    async fn last_waiter_cancellation_keeps_unconfirmed_cleanup_signal() {
        let (sender, result) = watch::channel::<Option<AcpProbeOutcome>>(None);
        let probe = Arc::new(AcpProbe {
            generation: 1,
            cancellation: CancellationToken::new(),
            waiters: AtomicUsize::new(1),
            result,
        });
        let cancel = CancellationToken::new();
        let handle = {
            let waiter = AcpProbeWaiter::new(probe.clone());
            let cancellation = cancel.clone();
            tokio::spawn(async move { waiter.wait(&cancellation).await })
        };
        cancel.cancel();
        while !probe.cancellation.is_cancelled() {
            tokio::task::yield_now().await;
        }
        sender
            .send(Some(AcpProbeOutcome {
                cleanup_unconfirmed: true,
                ..Default::default()
            }))
            .expect("send outcome");
        let outcome = handle.await.expect("joined").expect("outcome");
        assert!(outcome.cleanup_unconfirmed);
    }

    #[test]
    fn try_join_does_not_revive_a_released_probe() {
        let (_sender, result) = watch::channel::<Option<AcpProbeOutcome>>(None);
        let probe = Arc::new(AcpProbe {
            generation: 1,
            cancellation: CancellationToken::new(),
            waiters: AtomicUsize::new(1),
            result,
        });
        drop(AcpProbeWaiter::new(probe.clone()));
        assert!(probe.is_cancelled());
        assert!(AcpProbeWaiter::try_join(probe).is_none());
    }

    #[tokio::test]
    async fn cancelled_owner_token_stops_the_shared_probe_and_clears_its_slot() {
        let slot: AcpProbeSlot = Arc::new(Mutex::new(None));
        let owner = CancellationToken::new();
        owner.cancel();
        let waiter = {
            let mut guard = slot.lock().await;
            let (probe, waiter) = start_acp_probe(
                &slot,
                1,
                std::env::temp_dir().to_string_lossy().into_owned(),
                owner,
            );
            *guard = Some(probe);
            waiter
        };
        let outcome = waiter
            .wait(&CancellationToken::new())
            .await
            .expect("outcome");
        assert!(outcome.error.is_some());
        assert!(slot.lock().await.is_none());
    }

    #[tokio::test]
    async fn marks_already_configured_agents_without_duplicates() {
        let mut candidates = vec![
            ExternalAcpCandidate {
                name: "Gemini CLI".into(),
                executable: "/usr/local/bin/gemini".into(),
                args: vec!["--acp".into()],
                configured: false,
                configured_id: None,
            },
            ExternalAcpCandidate {
                name: "Codex ACP".into(),
                executable: "/usr/local/bin/codex-acp".into(),
                args: Vec::new(),
                configured: false,
                configured_id: None,
            },
        ];
        let configured = BTreeMap::from([(
            "gemini".to_owned(),
            CustomAcpAgent {
                name: "Gemini".into(),
                enabled: true,
                executable: "/usr/local/bin/gemini".into(),
                args: vec!["--acp".into()],
                env: BTreeMap::new(),
            },
        )]);
        mark_configured(&mut candidates, &configured, ".").await;
        assert!(candidates[0].configured);
        assert_eq!(candidates[0].configured_id.as_deref(), Some("gemini"));
        assert!(!candidates[1].configured);
        assert_eq!(candidates[1].configured_id, None);
    }

    #[tokio::test]
    async fn mark_configured_checks_args_prefers_enabled_and_avoids_basename_collisions() {
        let dir = TempDir::new().expect("temp dir");
        let bin_a = dir.path().join("a");
        let bin_b = dir.path().join("b");
        std::fs::create_dir_all(&bin_a).expect("bin_a");
        std::fs::create_dir_all(&bin_b).expect("bin_b");
        let file_a = bin_a.join(if cfg!(windows) { "agent.exe" } else { "agent" });
        let file_b = bin_b.join(if cfg!(windows) { "agent.exe" } else { "agent" });
        write_executable(&file_a, "");
        write_executable(&file_b, "");
        let path_a = file_a.to_string_lossy().into_owned();
        let path_b = file_b.to_string_lossy().into_owned();

        let mut candidates = vec![
            ExternalAcpCandidate {
                name: "Agent A".into(),
                executable: path_a.clone(),
                args: vec!["--acp".into()],
                configured: false,
                configured_id: None,
            },
            ExternalAcpCandidate {
                name: "Agent A Other Args".into(),
                executable: path_a.clone(),
                args: vec!["--print".into()],
                configured: false,
                configured_id: None,
            },
            ExternalAcpCandidate {
                name: "Agent B".into(),
                executable: path_b,
                args: vec!["--acp".into()],
                configured: false,
                configured_id: None,
            },
        ];
        let configured = BTreeMap::from([
            (
                "aaa-disabled".to_owned(),
                CustomAcpAgent {
                    name: "Disabled".into(),
                    enabled: false,
                    executable: path_a.clone(),
                    args: vec!["--acp".into()],
                    env: BTreeMap::new(),
                },
            ),
            (
                "zzz-enabled".to_owned(),
                CustomAcpAgent {
                    name: "Enabled".into(),
                    enabled: true,
                    executable: path_a,
                    args: vec!["--acp".into()],
                    env: BTreeMap::new(),
                },
            ),
        ]);
        let cwd = dir.path().to_str().expect("cwd");
        mark_configured(&mut candidates, &configured, cwd).await;
        assert!(candidates[0].configured);
        assert_eq!(candidates[0].configured_id.as_deref(), Some("zzz-enabled"));
        assert!(!candidates[1].configured);
        assert_eq!(candidates[1].configured_id, None);
        assert!(!candidates[2].configured);
        assert_eq!(candidates[2].configured_id, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn mark_configured_matches_symlinked_executable() {
        let dir = TempDir::new().expect("temp dir");
        let real = dir.path().join("real-acp");
        let link = dir.path().join("link-acp");
        write_executable(&real, "");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        let mut candidates = vec![ExternalAcpCandidate {
            name: "Real".into(),
            executable: real.to_string_lossy().into_owned(),
            args: vec!["acp".into()],
            configured: false,
            configured_id: None,
        }];
        let configured = BTreeMap::from([(
            "linked".to_owned(),
            CustomAcpAgent {
                name: "Linked".into(),
                enabled: true,
                executable: link.to_string_lossy().into_owned(),
                args: vec!["acp".into()],
                env: BTreeMap::new(),
            },
        )]);
        mark_configured(
            &mut candidates,
            &configured,
            dir.path().to_str().expect("cwd"),
        )
        .await;
        assert!(candidates[0].configured);
        assert_eq!(candidates[0].configured_id.as_deref(), Some("linked"));
    }

    #[tokio::test]
    async fn mark_configured_does_not_match_bare_command_resolved_to_different_file() {
        let dir = TempDir::new().expect("temp dir");
        let system_bin = dir.path().join("system");
        let profile_bin = dir.path().join("profile");
        std::fs::create_dir_all(&system_bin).expect("system bin");
        std::fs::create_dir_all(&profile_bin).expect("profile bin");
        let binary_name = if cfg!(windows) {
            "gemini.exe"
        } else {
            "gemini"
        };
        let system_gemini = system_bin.join(binary_name);
        let profile_gemini = profile_bin.join(binary_name);
        write_executable(&system_gemini, "");
        write_executable(&profile_gemini, "");

        let mut candidates = vec![
            ExternalAcpCandidate {
                name: "Gemini CLI".into(),
                executable: system_gemini.to_string_lossy().into_owned(),
                args: vec!["--acp".into()],
                configured: false,
                configured_id: None,
            },
            ExternalAcpCandidate {
                name: "Gemini CLI".into(),
                executable: profile_gemini.to_string_lossy().into_owned(),
                args: vec!["--acp".into()],
                configured: false,
                configured_id: None,
            },
        ];
        let configured = BTreeMap::from([(
            "profile-gemini".to_owned(),
            CustomAcpAgent {
                name: "Profile Gemini".into(),
                enabled: true,
                executable: "gemini".into(),
                args: vec!["--acp".into()],
                env: BTreeMap::from([("PATH".into(), profile_bin.to_string_lossy().into_owned())]),
            },
        )]);
        mark_configured(
            &mut candidates,
            &configured,
            dir.path().to_str().expect("cwd"),
        )
        .await;
        assert!(!candidates[0].configured);
        assert_eq!(candidates[0].configured_id, None);
        assert!(candidates[1].configured);
        assert_eq!(
            candidates[1].configured_id.as_deref(),
            Some("profile-gemini")
        );
    }

    #[tokio::test]
    async fn detects_known_agent_on_search_path() {
        let dir = TempDir::new().expect("temp dir");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).expect("bin dir");
        let file = if cfg!(windows) {
            bin.join("gemini.exe")
        } else {
            bin.join("gemini")
        };
        write_executable(&file, "");
        let agent = known("Gemini CLI", "gemini", &["--acp"]);
        let search = OsString::from(bin.to_string_lossy().into_owned());
        let detected = detect(&agent, dir.path().to_str().expect("cwd"), &search)
            .await
            .expect("detected");
        assert_eq!(detected.name, "Gemini CLI");
        assert_eq!(detected.executable, file.to_string_lossy().into_owned());
        assert_eq!(detected.args, vec!["--acp".to_owned()]);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn discovery_keeps_windows_cmd_shim_path() {
        let dir = TempDir::new().expect("temp dir");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).expect("bin dir");
        std::fs::write(bin.join("mock-target.exe"), b"").expect("target exe");
        std::fs::write(
            bin.join("mock.cmd"),
            "@ECHO off\r\n\
             GOTO start\r\n\
             :find_dp0\r\n\
             SET dp0=%~dp0\r\n\
             EXIT /b\r\n\
             :start\r\n\
             SETLOCAL\r\n\
             CALL :find_dp0\r\n\
             \"%dp0%\\mock-target.exe\"   %*\r\n",
        )
        .expect("cmd shim");
        let agent = known("Mock ACP", "mock", &["--acp"]);
        let search = OsString::from(bin.to_string_lossy().into_owned());
        let detected = detect(&agent, dir.path().to_str().expect("cwd"), &search)
            .await
            .expect("detected");
        assert_eq!(
            detected.executable,
            bin.join("mock.cmd").to_string_lossy().into_owned()
        );
        assert_eq!(detected.args, vec!["--acp".to_owned()]);
    }

    #[cfg(unix)]
    fn test_search_path(bin: &Path) -> OsString {
        let mut dirs = vec![bin.to_path_buf()];
        if let Some(path) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&path));
        }
        std::env::join_paths(dirs).expect("search path")
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn path_discovery_does_not_run_candidates() {
        let dir = TempDir::new().expect("temp dir");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).expect("bin dir");
        let marker = dir.path().join("ran");
        let script = format!(
            "#!/bin/sh\nprintf ran > '{}'\n",
            marker.to_string_lossy().replace('\'', "'\\''")
        );
        write_executable(&bin.join("maka-mock-acp"), &script);
        let catalog = [known("Mock ACP", "maka-mock-acp", &["--acp"])];
        let search = OsString::from(bin.to_string_lossy().into_owned());
        let candidates = discover_in(
            &catalog,
            dir.path().to_str().expect("cwd"),
            &search,
            &CancellationToken::new(),
        )
        .await
        .expect("discover candidates");
        assert_eq!(
            candidates,
            vec![ExternalAcpCandidate {
                name: "Mock ACP".into(),
                executable: bin.join("maka-mock-acp").to_string_lossy().into_owned(),
                args: vec!["--acp".into()],
                configured: false,
                configured_id: None,
            }]
        );
        assert!(!marker.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn deduplicates_symlinked_aliases_before_probing() {
        let dir = TempDir::new().expect("temp dir");
        let bin = dir.path().join("bin");
        let origin = dir.path().join("cursor-agent/versions/1.0");
        std::fs::create_dir_all(&bin).expect("bin dir");
        std::fs::create_dir_all(&origin).expect("origin dir");
        let acp_script = r#"#!/usr/bin/env node
const readline = require('readline');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const { id, method } = JSON.parse(line);
  if (method === 'initialize') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, result: { protocolVersion: 2, info: { name: 'cursor', version: '1.0' }, capabilities: {}, authMethods: [] } }) + '\n');
  }
});
"#;
        let real = origin.join("cursor-agent");
        write_executable(&real, acp_script);
        std::os::unix::fs::symlink(&real, bin.join("cursor-agent")).expect("symlink primary");
        std::os::unix::fs::symlink(&real, bin.join("agent")).expect("symlink alias");
        let catalog = [
            known("Cursor", "cursor-agent", &["acp"]),
            KnownAgent {
                name: "Cursor",
                binary: "agent",
                args: &["acp"],
                confirm_origin: Some(is_cursor_origin),
            },
        ];
        let cwd = dir.path().to_string_lossy().into_owned();
        let candidates = discover_in(
            &catalog,
            &cwd,
            &test_search_path(&bin),
            &CancellationToken::new(),
        )
        .await
        .expect("discover candidates");
        assert_eq!(
            candidates,
            vec![ExternalAcpCandidate {
                name: "Cursor".into(),
                executable: bin.join("cursor-agent").to_string_lossy().into_owned(),
                args: vec!["acp".into()],
                configured: false,
                configured_id: None,
            }]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cursor_agent_alias_skips_unrelated_agent_binary() {
        let dir = TempDir::new().expect("temp dir");
        let bin = dir.path().join("notcursor");
        std::fs::create_dir_all(&bin).expect("bin dir");
        write_executable(&bin.join("agent"), "#!/bin/sh\nexit 0\n");
        let agent_rule = KnownAgent {
            name: "Cursor",
            binary: "agent",
            args: &["acp"],
            confirm_origin: Some(is_cursor_origin),
        };
        let search = OsString::from(bin.to_string_lossy().into_owned());
        let detected = detect(&agent_rule, dir.path().to_str().expect("cwd"), &search).await;
        assert!(detected.is_none());

        let cursor_dir = dir.path().join("cursor-agent");
        std::fs::create_dir_all(&cursor_dir).expect("cursor dir");
        write_executable(&cursor_dir.join("agent"), "#!/bin/sh\nexit 0\n");
        let cursor_search = OsString::from(cursor_dir.to_string_lossy().into_owned());
        let confirmed = detect(
            &agent_rule,
            dir.path().to_str().expect("cwd"),
            &cursor_search,
        )
        .await;
        assert!(confirmed.is_some());
    }

    #[test]
    fn cursor_origin_accepts_cursor_ancestors_and_rejects_unrelated_paths() {
        assert!(!is_cursor_origin(Path::new("/tmp/notcursor/agent")));
        assert!(!is_cursor_origin(Path::new(
            "/Program Files/nodejs/node.exe"
        )));
        assert!(is_cursor_origin(Path::new(
            "/Users/demo/.local/share/cursor-agent/versions/1.0/cursor-agent"
        )));
        assert!(is_cursor_origin(Path::new(
            "/Users/demo/AppData/Roaming/npm/node_modules/@cursor/agent/dist/cli.js"
        )));
    }

    #[test]
    fn common_bin_dirs_includes_additional_agent_install_locations() {
        let home = Path::new("/tmp/maka-home-test");
        let dirs = common_bin_dirs_for(Some(home));
        for expected in [
            ".kimi-code/bin",
            ".codebuddy/bin",
            ".gemini/antigravity/bin",
            "bin",
        ] {
            assert!(
                dirs.contains(&home.join(expected)),
                "expected {expected} in common_bin_dirs"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn keeps_only_candidates_that_complete_the_acp_handshake() {
        let dir = TempDir::new().expect("temp dir");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).expect("bin dir");
        let acp_script = r#"#!/usr/bin/env node
const readline = require('readline');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
function send(msg) { process.stdout.write(JSON.stringify(msg) + '\n'); }
rl.on('line', (line) => {
  if (!line.trim()) return;
  const { id, method } = JSON.parse(line);
  if (method === 'initialize') {
    send({ jsonrpc: '2.0', id, result: { protocolVersion: 2, info: { name: 'mock', version: '1.0' }, capabilities: {}, authMethods: [] } });
  }
});
"#;
        write_executable(&bin.join("maka-mock-acp"), acp_script);
        write_executable(&bin.join("maka-mock-plain"), "#!/bin/sh\nexit 1\n");
        let catalog = [
            known("Mock ACP", "maka-mock-acp", &[]),
            known("Mock Plain", "maka-mock-plain", &[]),
        ];
        let cwd = dir.path().to_string_lossy().into_owned();
        let search = test_search_path(&bin);
        let outcome = verify_in(&catalog, &cwd, &search, &search, CancellationToken::new()).await;
        assert_eq!(
            outcome.candidates,
            vec![ExternalAcpCandidate {
                name: "Mock ACP".into(),
                executable: bin.join("maka-mock-acp").to_string_lossy().into_owned(),
                args: Vec::new(),
                configured: false,
                configured_id: None,
            }]
        );
        assert!(!outcome.cleanup_unconfirmed);
        assert!(outcome.error.is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn detect_all_deduplicates_same_target_and_keeps_distinct_args() {
        let dir = TempDir::new().expect("temp dir");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).expect("bin dir");
        let real = bin.join("cursor-agent");
        write_executable(&real, "#!/bin/sh\nexit 0\n");
        std::os::unix::fs::symlink(&real, bin.join("agent")).expect("alias");
        let catalog = [
            known("Cursor", "cursor-agent", &["acp"]),
            known("Cursor", "agent", &["acp"]),
        ];
        let cwd = dir.path().to_str().expect("cwd").to_owned();
        let search = OsString::from(bin.to_string_lossy().into_owned());
        let detected = detect_all(&catalog, &cwd, &search, &CancellationToken::new())
            .await
            .expect("catalog");
        assert_eq!(detected.len(), 1);
        assert_eq!(
            detected[0].canonical_target,
            tokio::fs::canonicalize(&real).await.expect("canonical")
        );

        let differing = [
            known("Cursor", "cursor-agent", &["acp"]),
            known("Cursor", "agent", &["acp", "--mcp"]),
        ];
        let detected = detect_all(&differing, &cwd, &search, &CancellationToken::new())
            .await
            .expect("catalog");
        assert_eq!(detected.len(), 2);
    }

    #[cfg(windows)]
    fn node_cmd_shim(script_rel: &str) -> String {
        format!(
            "@ECHO off\r\nSET \"_prog=%~dp0\\node.exe\"\r\n\"%_prog%\" \"%~dp0\\{script_rel}\" %*\r\n"
        )
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_cmd_shim_origin_checks_unwrapped_target() {
        let dir = TempDir::new().expect("temp dir");
        let cwd = dir.path().to_str().expect("cwd").to_owned();
        let cursor_rule = KnownAgent {
            name: "Cursor",
            binary: "agent",
            args: &["acp"],
            confirm_origin: Some(is_cursor_origin),
        };

        let cursor_bin = dir.path().join("cursor-bin");
        let cursor_js = cursor_bin.join(r"node_modules\@cursor\agent\dist\cli.js");
        std::fs::create_dir_all(cursor_js.parent().expect("script dir")).expect("cursor dirs");
        std::fs::write(cursor_bin.join("node.exe"), b"").expect("node.exe");
        std::fs::write(&cursor_js, b"").expect("cli.js");
        std::fs::write(
            cursor_bin.join("agent.cmd"),
            node_cmd_shim(r"node_modules\@cursor\agent\dist\cli.js"),
        )
        .expect("cursor shim");

        let other_bin = dir.path().join("other-bin");
        let other_js = other_bin.join(r"node_modules\other\cli.js");
        std::fs::create_dir_all(other_js.parent().expect("script dir")).expect("other dirs");
        std::fs::write(other_bin.join("node.exe"), b"").expect("node.exe");
        std::fs::write(&other_js, b"").expect("cli.js");
        std::fs::write(
            other_bin.join("agent.cmd"),
            node_cmd_shim(r"node_modules\other\cli.js"),
        )
        .expect("other shim");

        let other_search = OsString::from(other_bin.to_string_lossy().into_owned());
        assert!(detect(&cursor_rule, &cwd, &other_search).await.is_none());

        let cursor_search = OsString::from(cursor_bin.to_string_lossy().into_owned());
        let detected = detect(&cursor_rule, &cwd, &cursor_search)
            .await
            .expect("cursor shim detected");
        assert_eq!(
            detected.executable,
            cursor_bin.join("agent.cmd").to_string_lossy().into_owned()
        );
        assert_eq!(
            detected.canonical_target,
            tokio::fs::canonicalize(&cursor_js)
                .await
                .expect("canonical")
        );
        assert_eq!(detected.logical_args, vec!["acp".to_owned()]);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_cmd_shim_deduplicates_aliases_pointing_to_same_target() {
        let dir = TempDir::new().expect("temp dir");
        let bin = dir.path().join("bin");
        let cli_js = bin.join(r"node_modules\@cursor\agent\dist\cli.js");
        std::fs::create_dir_all(cli_js.parent().expect("script dir")).expect("bin dirs");
        std::fs::write(bin.join("node.exe"), b"").expect("node.exe");
        std::fs::write(&cli_js, b"").expect("cli.js");
        std::fs::write(
            bin.join("cursor-agent.cmd"),
            node_cmd_shim(r"node_modules\@cursor\agent\dist\cli.js"),
        )
        .expect("primary shim");
        std::fs::write(
            bin.join("agent.cmd"),
            node_cmd_shim(r"node_modules\@cursor\agent\dist\cli.js"),
        )
        .expect("alias shim");
        let catalog = [
            known("Cursor", "cursor-agent", &["acp"]),
            KnownAgent {
                name: "Cursor",
                binary: "agent",
                args: &["acp"],
                confirm_origin: Some(is_cursor_origin),
            },
        ];
        let cwd = dir.path().to_str().expect("cwd").to_owned();
        let search = OsString::from(bin.to_string_lossy().into_owned());
        let detected = detect_all(&catalog, &cwd, &search, &CancellationToken::new())
            .await
            .expect("catalog");
        assert_eq!(detected.len(), 1);
        assert_eq!(
            detected[0].executable,
            bin.join("cursor-agent.cmd").to_string_lossy().into_owned()
        );
        assert_eq!(
            detected[0].canonical_target,
            tokio::fs::canonicalize(&cli_js).await.expect("canonical")
        );

        let differing = [
            known("Cursor", "cursor-agent", &["acp"]),
            KnownAgent {
                name: "Cursor",
                binary: "agent",
                args: &["acp", "--mcp"],
                confirm_origin: Some(is_cursor_origin),
            },
        ];
        let detected = detect_all(&differing, &cwd, &search, &CancellationToken::new())
            .await
            .expect("catalog");
        assert_eq!(detected.len(), 2);
    }
}
