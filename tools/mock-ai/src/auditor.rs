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

//! Protected Layer-2 full-stack `RuntimeAuditor` for Maka black-box runs.
//!
//! Extends `ProtocolWatchdog` wire checks into a single unified post-run audit covering
//! protocol invariants, SQLite file/WAL hygiene, resource ceilings (RSS/FD/shutdown),
//! orphan child processes, and caller-supplied database/event-log assertions.

use crate::watchdog::{ViolationKind, WatchdogSnapshot};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

const SQLITE_HEADER_MAGIC: &[u8; 16] = b"SQLite format 3\0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditCategory {
    Protocol,
    Storage,
    Resources,
    Processes,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditSeverity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditFinding {
    pub category: AuditCategory,
    pub severity: AuditSeverity,
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub evidence: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomCheckResult {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditMetrics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_rss_kib: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fd_delta: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shutdown_ms: Option<u64>,
    pub sqlite_files_checked: usize,
    pub lingering_pids: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RuntimeAuditConfig {
    pub require_zero_watchdog_violations: bool,
    #[serde(default)]
    pub allowed_watchdog_kinds: Vec<ViolationKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rss_kib: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_fd_delta: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_shutdown_ms: Option<u64>,
    pub require_valid_sqlite_headers: bool,
    pub require_clean_wal_checkpoint: bool,
}

impl Default for RuntimeAuditConfig {
    fn default() -> Self {
        Self {
            require_zero_watchdog_violations: true,
            allowed_watchdog_kinds: Vec::new(),
            max_rss_kib: None,
            max_fd_delta: None,
            max_shutdown_ms: None,
            require_valid_sqlite_headers: true,
            require_clean_wal_checkpoint: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditReport {
    pub passed: bool,
    pub findings: Vec<AuditFinding>,
    pub metrics: AuditMetrics,
    pub watchdog: WatchdogSnapshot,
    pub custom_checks: Vec<CustomCheckResult>,
}

impl AuditReport {
    pub fn error_count(&self) -> usize {
        self.findings
            .iter()
            .filter(|f| f.severity == AuditSeverity::Error)
            .count()
    }

    pub fn primary_violation_kind(&self) -> String {
        if let Some(first) = self
            .findings
            .iter()
            .find(|f| f.severity == AuditSeverity::Error)
        {
            return first.code.clone();
        }
        "ok".to_string()
    }
}

pub struct RuntimeAuditor {
    config: RuntimeAuditConfig,
    findings: Vec<AuditFinding>,
    metrics: AuditMetrics,
    watchdog: WatchdogSnapshot,
    custom_checks: Vec<CustomCheckResult>,
}

impl RuntimeAuditor {
    pub fn new(config: RuntimeAuditConfig) -> Self {
        Self {
            config,
            findings: Vec::new(),
            metrics: AuditMetrics::default(),
            watchdog: WatchdogSnapshot::default(),
            custom_checks: Vec::new(),
        }
    }

    pub fn strict() -> Self {
        Self::new(RuntimeAuditConfig {
            require_zero_watchdog_violations: true,
            allowed_watchdog_kinds: Vec::new(),
            max_rss_kib: None,
            max_fd_delta: None,
            max_shutdown_ms: Some(30_000),
            require_valid_sqlite_headers: true,
            require_clean_wal_checkpoint: true,
        })
    }

    pub fn audit_watchdog(&mut self, snapshot: WatchdogSnapshot) -> &mut Self {
        if self.config.require_zero_watchdog_violations {
            for (kind, &count) in &snapshot.by_kind {
                if count == 0 || self.config.allowed_watchdog_kinds.contains(kind) {
                    continue;
                }
                let sample = snapshot
                    .recent
                    .iter()
                    .find(|record| record.kind == *kind)
                    .map(|record| {
                        json!({
                            "sessionKey": record.session_key,
                            "model": record.model,
                            "sequence": record.sequence,
                            "detail": record.detail,
                            "promptBytes": record.prompt_bytes,
                        })
                    })
                    .unwrap_or(Value::Null);
                self.findings.push(AuditFinding {
                    category: AuditCategory::Protocol,
                    severity: AuditSeverity::Error,
                    code: format!("watchdog::{kind:?}"),
                    message: format!(
                        "ProtocolWatchdog recorded {count} violation(s) of kind {kind:?}"
                    ),
                    evidence: json!({
                        "kind": kind,
                        "count": count,
                        "sample": sample,
                    }),
                });
            }
        }
        self.watchdog = snapshot;
        self
    }

    pub fn audit_rss_kib(&mut self, rss_kib: u64) -> &mut Self {
        self.metrics.peak_rss_kib = Some(
            self.metrics
                .peak_rss_kib
                .map_or(rss_kib, |prev| prev.max(rss_kib)),
        );
        if let Some(limit) = self.config.max_rss_kib
            && rss_kib > limit
        {
            self.findings.push(AuditFinding {
                category: AuditCategory::Resources,
                severity: AuditSeverity::Error,
                code: "resources::rss_ceiling_exceeded".into(),
                message: format!("Peak RSS {rss_kib} KiB exceeded ceiling {limit} KiB"),
                evidence: json!({ "observedKib": rss_kib, "limitKib": limit }),
            });
        }
        self
    }

    pub fn audit_fd_delta(&mut self, delta: i64) -> &mut Self {
        self.metrics.fd_delta = Some(delta);
        if let Some(limit) = self.config.max_fd_delta
            && delta > limit
        {
            self.findings.push(AuditFinding {
                category: AuditCategory::Resources,
                severity: AuditSeverity::Error,
                code: "resources::fd_leak".into(),
                message: format!("Open FD delta {delta} exceeded ceiling {limit}"),
                evidence: json!({ "fdDelta": delta, "limit": limit }),
            });
        }
        self
    }

    pub fn audit_shutdown_latency(&mut self, elapsed: Duration) -> &mut Self {
        let ms = elapsed.as_millis().min(u64::MAX as u128) as u64;
        self.metrics.shutdown_ms = Some(ms);
        if let Some(limit) = self.config.max_shutdown_ms
            && ms > limit
        {
            self.findings.push(AuditFinding {
                category: AuditCategory::Processes,
                severity: AuditSeverity::Error,
                code: "processes::shutdown_timeout".into(),
                message: format!("Shutdown latency {ms} ms exceeded ceiling {limit} ms"),
                evidence: json!({ "shutdownMs": ms, "limitMs": limit }),
            });
        }
        self
    }

    pub fn audit_sqlite_file(&mut self, path: &Path) -> &mut Self {
        self.metrics.sqlite_files_checked += 1;
        if self.config.require_valid_sqlite_headers {
            match File::open(path) {
                Ok(mut file) => {
                    let mut header = [0u8; 16];
                    match file.read_exact(&mut header) {
                        Ok(()) if &header == SQLITE_HEADER_MAGIC => {}
                        Ok(()) => {
                            self.findings.push(AuditFinding {
                                category: AuditCategory::Storage,
                                severity: AuditSeverity::Error,
                                code: "storage::invalid_sqlite_header".into(),
                                message: format!(
                                    "File {} does not start with valid SQLite 3 magic header",
                                    path.display()
                                ),
                                evidence: json!({ "path": path.display().to_string() }),
                            });
                        }
                        Err(err) => {
                            self.findings.push(AuditFinding {
                                category: AuditCategory::Storage,
                                severity: AuditSeverity::Error,
                                code: "storage::truncated_sqlite_file".into(),
                                message: format!(
                                    "Failed reading SQLite header from {}: {err}",
                                    path.display()
                                ),
                                evidence: json!({ "path": path.display().to_string() }),
                            });
                        }
                    }
                }
                Err(err) => {
                    self.findings.push(AuditFinding {
                        category: AuditCategory::Storage,
                        severity: AuditSeverity::Error,
                        code: "storage::missing_sqlite_file".into(),
                        message: format!("Missing SQLite file {}: {err}", path.display()),
                        evidence: json!({ "path": path.display().to_string() }),
                    });
                }
            }
        }

        if self.config.require_clean_wal_checkpoint {
            for suffix in ["-wal", "-shm", "-journal"] {
                let sidecar = Path::new(&format!("{}{}", path.display(), suffix)).to_path_buf();
                if let Ok(meta) = std::fs::metadata(&sidecar)
                    && meta.len() > 0
                {
                    self.findings.push(AuditFinding {
                        category: AuditCategory::Storage,
                        severity: AuditSeverity::Error,
                        code: "storage::uncheckpointed_sidecar".into(),
                        message: format!(
                            "Non-empty SQLite sidecar {} remained after graceful shutdown ({} bytes)",
                            sidecar.display(),
                            meta.len()
                        ),
                        evidence: json!({
                            "path": sidecar.display().to_string(),
                            "bytes": meta.len(),
                        }),
                    });
                }
            }
        }
        self
    }

    pub fn audit_state_root_dir(&mut self, root: &Path) -> &mut Self {
        match std::fs::symlink_metadata(root) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                self.findings.push(AuditFinding {
                    category: AuditCategory::Storage,
                    severity: AuditSeverity::Error,
                    code: "storage::missing_state_root".into(),
                    message: format!("State root {} is not a directory", root.display()),
                    evidence: json!({ "path": root.display().to_string() }),
                });
                return self;
            }
            Err(err) => {
                self.findings.push(AuditFinding {
                    category: AuditCategory::Storage,
                    severity: AuditSeverity::Error,
                    code: "storage::missing_state_root".into(),
                    message: format!("Missing state root directory {}: {err}", root.display()),
                    evidence: json!({ "path": root.display().to_string() }),
                });
                return self;
            }
        }

        let before_count = self.metrics.sqlite_files_checked;
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                // Use symlink_metadata so directory symlinks cannot cause traversal cycles.
                let Ok(meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink() {
                    continue;
                }
                if meta.is_dir() {
                    stack.push(path);
                } else if path
                    .extension()
                    .is_some_and(|ext| ext == "sqlite" || ext == "db" || ext == "sqlite3")
                {
                    self.audit_sqlite_file(&path);
                }
            }
        }

        if self.config.require_valid_sqlite_headers
            && self.metrics.sqlite_files_checked == before_count
        {
            self.findings.push(AuditFinding {
                category: AuditCategory::Storage,
                severity: AuditSeverity::Error,
                code: "storage::no_sqlite_files_found".into(),
                message: format!(
                    "State root {} contained zero SQLite database files",
                    root.display()
                ),
                evidence: json!({ "path": root.display().to_string() }),
            });
        }
        self
    }

    /// Check that none of the recorded child PIDs remain alive after shutdown.
    pub fn audit_no_lingering_pids(&mut self, pids: &[u32]) -> &mut Self {
        for &pid in pids {
            if pid_is_alive(pid) {
                self.metrics.lingering_pids.push(pid);
                self.findings.push(AuditFinding {
                    category: AuditCategory::Processes,
                    severity: AuditSeverity::Error,
                    code: "processes::orphan_child".into(),
                    message: format!("Child process PID {pid} remained alive after shutdown"),
                    evidence: json!({ "pid": pid }),
                });
            }
        }
        self
    }

    /// Record a domain-specific invariant check (e.g. `PRAGMA quick_check` or event-log monotonicity).
    pub fn record_check(
        &mut self,
        name: impl Into<String>,
        passed: bool,
        detail: impl Into<String>,
        evidence: Value,
    ) -> &mut Self {
        let name = name.into();
        let detail = detail.into();
        self.custom_checks.push(CustomCheckResult {
            name: name.clone(),
            passed,
            detail: detail.clone(),
        });
        if !passed {
            self.findings.push(AuditFinding {
                category: AuditCategory::Custom,
                severity: AuditSeverity::Error,
                code: format!("invariant::{name}"),
                message: detail,
                evidence,
            });
        }
        self
    }

    pub fn finish(self) -> AuditReport {
        let passed = self
            .findings
            .iter()
            .all(|f| f.severity != AuditSeverity::Error);
        AuditReport {
            passed,
            findings: self.findings,
            metrics: self.metrics,
            watchdog: self.watchdog,
            custom_checks: self.custom_checks,
        }
    }
}

#[cfg(unix)]
fn pid_is_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(windows)]
fn pid_is_alive(pid: u32) -> bool {
    let filter = format!("PID eq {pid}");
    let Ok(output) = std::process::Command::new("tasklist")
        .args(["/FI", &filter, "/FO", "CSV", "/NH"])
        .output()
    else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let needle = format!(r#","{pid}","#);
    stdout.lines().any(|line| line.contains(&needle))
}

#[cfg(not(any(unix, windows)))]
fn pid_is_alive(_pid: u32) -> bool {
    false
}
