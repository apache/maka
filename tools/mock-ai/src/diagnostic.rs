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

//! Protected Layer-2 Agent-Native structured `DiagnosticBundle`.
//!
//! Emits compact, machine-parseable failure bundles (`MAKA_DIAGNOSTIC_BUNDLE=<json>` and
//! optional `MAKA_DIAGNOSTIC_DIR/*.diagnostic.json`) so post-merge triage and repair agents
//! receive exact seeds, violation codes, and shrunk event sequences directly.

use crate::auditor::AuditReport;
use crate::watchdog::WatchdogSnapshot;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static DIAGNOSTIC_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

pub const DIAGNOSTIC_SCHEMA_VERSION: u32 = 1;
pub const DIAGNOSTIC_DIR_ENV: &str = "MAKA_DIAGNOSTIC_DIR";
pub const DIAGNOSTIC_LINE_PREFIX: &str = "MAKA_DIAGNOSTIC_BUNDLE=";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticEvent {
    pub seq: u64,
    pub kind: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub data: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticBundle {
    pub schema_version: u32,
    pub scenario: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    pub violation_kind: String,
    pub summary: String,
    pub invariant_diff: Value,
    pub shrunk_event_sequence: Vec<DiagnosticEvent>,
    pub watchdog: WatchdogSnapshot,
    pub auditor: AuditReport,
    pub created_at_ms: u64,
}

impl DiagnosticBundle {
    pub fn from_audit(
        scenario: impl Into<String>,
        seed: Option<u64>,
        auditor: AuditReport,
    ) -> Self {
        let scenario = scenario.into();
        let violation_kind = auditor.primary_violation_kind();
        let summary = if auditor.findings.is_empty() {
            format!("Scenario {scenario} passed with 0 findings")
        } else {
            auditor
                .findings
                .iter()
                .map(|f| format!("[{}] {}", f.code, f.message))
                .collect::<Vec<_>>()
                .join("; ")
        };

        let mut shrunk_event_sequence: Vec<DiagnosticEvent> = auditor
            .watchdog
            .recent
            .iter()
            .take(16)
            .map(|record| DiagnosticEvent {
                seq: record.sequence,
                kind: format!("watchdog::{:?}", record.kind),
                detail: record.detail.clone(),
                data: json!({
                    "sessionKey": record.session_key,
                    "model": record.model,
                    "promptBytes": record.prompt_bytes,
                }),
            })
            .collect();

        if shrunk_event_sequence.is_empty() {
            for (idx, finding) in auditor.findings.iter().enumerate() {
                shrunk_event_sequence.push(DiagnosticEvent {
                    seq: (idx + 1) as u64,
                    kind: finding.code.clone(),
                    detail: finding.message.clone(),
                    data: finding.evidence.clone(),
                });
            }
        }

        let invariant_diff = json!({
            "errorCount": auditor.error_count(),
            "findings": auditor.findings.iter().map(|f| json!({
                "code": f.code,
                "category": f.category,
                "message": f.message,
                "evidence": f.evidence,
            })).collect::<Vec<_>>(),
        });

        let watchdog = auditor.watchdog.clone();
        Self {
            schema_version: DIAGNOSTIC_SCHEMA_VERSION,
            scenario,
            seed,
            violation_kind,
            summary,
            invariant_diff,
            shrunk_event_sequence,
            watchdog,
            auditor,
            created_at_ms: now_ms(),
        }
    }

    pub fn with_events(mut self, events: Vec<DiagnosticEvent>) -> Self {
        self.shrunk_event_sequence = events;
        self
    }

    pub fn to_json_line(&self) -> Result<String, String> {
        let encoded = serde_json::to_string(self).map_err(|e| e.to_string())?;
        Ok(format!("{DIAGNOSTIC_LINE_PREFIX}{encoded}"))
    }

    pub fn write_to_dir(&self, dir: &Path) -> Result<PathBuf, String> {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("failed creating diagnostic dir {}: {e}", dir.display()))?;
        let safe_name: String = self
            .scenario
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let seq = DIAGNOSTIC_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let file = dir.join(format!(
            "{safe_name}-{}-p{}-s{}.diagnostic.json",
            self.created_at_ms,
            std::process::id(),
            seq
        ));
        let pretty = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&file, pretty)
            .map_err(|e| format!("failed writing diagnostic bundle {}: {e}", file.display()))?;
        Ok(file)
    }

    /// Persist to `MAKA_DIAGNOSTIC_DIR` if configured and return the emitted artifact path.
    pub fn emit_if_configured(&self) -> Result<Option<PathBuf>, String> {
        let Ok(dir) = std::env::var(DIAGNOSTIC_DIR_ENV) else {
            return Ok(None);
        };
        if dir.trim().is_empty() {
            return Ok(None);
        }
        self.write_to_dir(Path::new(&dir)).map(Some)
    }
}

/// Assert that a `RuntimeAuditor` report passed; on failure, emit a structured
/// `DiagnosticBundle` (both to `MAKA_DIAGNOSTIC_DIR` if set and stderr) and panic.
pub fn assert_audit_clean(scenario: impl Into<String>, seed: Option<u64>, report: AuditReport) {
    if report.passed {
        return;
    }
    let bundle = DiagnosticBundle::from_audit(scenario, seed, report);
    if let Ok(Some(path)) = bundle.emit_if_configured() {
        eprintln!("Wrote diagnostic bundle: {}", path.display());
    }
    if let Ok(line) = bundle.to_json_line() {
        eprintln!("{line}");
    }
    panic!(
        "RuntimeAuditor failed for scenario '{}' (seed={:?}, violation={}): {}",
        bundle.scenario, bundle.seed, bundle.violation_kind, bundle.summary
    );
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
