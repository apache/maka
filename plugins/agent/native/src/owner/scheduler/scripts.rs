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

use super::automation_tools::AutomationTools;
use super::*;
use maka_agent_facts::tools::ToolError;
use maka_code_runtime::{
    CellAbort, CellContext, CellDiagnosticKind, CellLimits, CellOutput, CellResult, CellStore,
};
use maka_sandbox::Sandbox;
use maka_scheduler::plan::{ScriptOutcome, StateUpdate, compact_script_state};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const SCRIPT_CPU_TIMEOUT: Duration = Duration::from_secs(15);
const SCRIPT_WALL_TIMEOUT: Duration = Duration::from_secs(30);
const SCRIPT_HEAP_BYTES: usize = 64 * 1024 * 1024;
const STATE_KEY: &str = "state";

pub(super) struct Check {
    pub id: String,
    pub revision: u64,
    pub result: Result<ScriptOutcome, String>,
}

impl Owner {
    pub(super) async fn check_scheduled_script(
        self: &Arc<Self>,
        approval: BackgroundGrant,
        source: String,
        prev_state: Option<&str>,
    ) -> Result<ScriptOutcome, String> {
        let target = approval.target();
        let session = self.session(&target.session_id).await?;
        let config = session.configuration;
        if session.archived
            || config.binding != target.binding
            || config.boundary_revision != target.boundary_revision
            || config.workspace != target.workspace
            || config.permissions != target.permissions
        {
            return Err("Conversation access changed. Update this automation to continue.".into());
        }
        self.run_script_check(
            &target.session_id,
            config,
            approval.sandbox_ceiling().unwrap_or(&Sandbox::Disabled),
            source,
            prev_state,
        )
        .await
    }

    pub(super) async fn check_room_scheduled_script(
        self: &Arc<Self>,
        approval: &Approval,
        source: String,
        prev_state: Option<&str>,
    ) -> Result<ScriptOutcome, String> {
        let Approval::RoomMessage {
            target,
            sandbox_ceiling,
        } = approval
        else {
            return Err("scheduler_execution_unavailable".into());
        };
        let room_id = &target.session_id;
        if !self.owns(room_id) || !self.rooms()?.exists(room_id).await.map_err(reason)? {
            return Err("scheduler_room_unavailable".into());
        }
        let session = self.session(room_id).await?;
        let config = session.configuration;
        if session.archived
            || config.binding != target.binding
            || config.boundary_revision != target.boundary_revision
            || config.workspace != target.workspace
            || config.permissions != target.permissions
        {
            return Err("scheduler_authorization_changed".into());
        }
        self.run_script_check(
            room_id,
            config,
            sandbox_ceiling.as_ref().unwrap_or(&Sandbox::Disabled),
            source,
            prev_state,
        )
        .await
    }

    pub(super) async fn check_discovery_script(
        self: &Arc<Self>,
        approval: &super::super::notifications::BackgroundApproval,
        tools: &super::DiscoveryToolGrant,
        source: String,
        prev_state: Option<&str>,
    ) -> Result<ScriptOutcome, String> {
        let target = &approval.target;
        if !self.settings.baka
            || !self.settings.scheduled_tasks
            || !self.baka.is(&target.session_id)
        {
            return Err("discovery_cancelled".into());
        }
        let session = self.session(&target.session_id).await?;
        super::super::discovery::check_target(&session, target)?;
        let config = self.discovery_script_config(session.configuration, tools);
        self.run_script_check(
            &target.session_id,
            config,
            approval
                .sandbox_ceiling
                .as_ref()
                .unwrap_or(&Sandbox::Disabled),
            source,
            prev_state,
        )
        .await
    }

    pub(super) fn discovery_script_config(
        &self,
        mut config: ResolvedConfiguration,
        tools: &super::DiscoveryToolGrant,
    ) -> ResolvedConfiguration {
        let mut allowed = self.discovery_worker_tools(&tools.names, config.tools.as_deref(), None);
        allowed.retain(|name| {
            name != super::super::discovery::COMPLETE && name != super::super::discovery::MEMORY
        });
        config.tools = Some(allowed);
        if tools.profile == DiscoveryWorkerTools::ReadOnly {
            config.permissions = super::super::discovery::permissions();
            config.native_access_before_external = None;
        }
        config
    }

    async fn run_script_check(
        self: &Arc<Self>,
        session_id: &str,
        config: ResolvedConfiguration,
        ceiling: &Sandbox,
        source: String,
        prev_state: Option<&str>,
    ) -> Result<ScriptOutcome, String> {
        self.check_automation(
            session_id,
            config,
            ceiling,
            source,
            prev_state,
            self.stop.child_token(),
        )
        .await
        .map_err(reason)?
        .result
    }

    async fn check_automation(
        self: &Arc<Self>,
        session_id: &str,
        mut config: ResolvedConfiguration,
        ceiling: &Sandbox,
        source: String,
        prev_state: Option<&str>,
        cancellation: CancellationToken,
    ) -> Result<ScriptExecution, ToolError> {
        Owner::apply_native_access(&mut config);
        let scope = self
            .current_work_scope(session_id, &config)
            .await
            .map_err(failed)?;
        let run_cancel = cancellation.child_token();
        let (lease, effects) = scope.accept(run_cancel.clone());
        let timed_out = Arc::new(AtomicBool::new(false));
        let timer_cancel = run_cancel.clone();
        let timer_flag = timed_out.clone();
        let watchdog = tokio::spawn(async move {
            tokio::time::sleep(SCRIPT_WALL_TIMEOUT).await;
            timer_flag.store(true, Ordering::Release);
            timer_cancel.cancel();
        });
        let built = AutomationTools::build(self, lease.store(), config, ceiling, &run_cancel).await;
        let result = match built {
            Ok((tools, metadata)) => {
                run_script_with_watchdog(
                    tools,
                    metadata,
                    source,
                    prev_state,
                    run_cancel.clone(),
                    timed_out.clone(),
                )
                .await
            }
            Err(
                error @ (ToolError::CleanupUnconfirmed(_)
                | ToolError::OutcomeUnknown(_)
                | ToolError::Persistence(_)),
            ) => Err(error),
            Err(_) if timed_out.load(Ordering::Acquire) => Ok(ScriptExecution {
                result: Err("Script check timed out".into()),
                stdout: String::new(),
                stderr: String::new(),
            }),
            Err(error) => Err(error),
        };
        watchdog.abort();
        run_cancel.cancel();
        effects
            .settle()
            .await
            .map_err(|error| ToolError::CleanupUnconfirmed(error.to_string()))?;
        lease.finish();
        result
    }

    pub(super) async fn test_script_preview(
        self: &Arc<Self>,
        session_id: &str,
        config: ResolvedConfiguration,
        ceiling: &Sandbox,
        source: String,
        cancellation: CancellationToken,
    ) -> Result<ScheduleScriptTestResult, String> {
        TaskSchedule::Script {
            source: source.clone(),
            every_seconds: 60,
            start_at: 0,
        }
        .validate()
        .map_err(reason)?;
        let start = Instant::now();
        let execution = self
            .check_automation(session_id, config, ceiling, source, None, cancellation)
            .await
            .map_err(reason)?;
        let duration_ms = start.elapsed().as_millis() as u64;
        let stdout = diagnostic(&execution.stdout).to_owned();
        let stderr = diagnostic(&execution.stderr).to_owned();
        Ok(match execution.result {
            Ok(outcome) => ScheduleScriptTestResult {
                ok: true,
                triggered: Some(outcome.triggered),
                stdout,
                stderr,
                error: None,
                duration_ms,
            },
            Err(error) => ScheduleScriptTestResult {
                ok: false,
                triggered: None,
                stdout,
                stderr,
                error: Some(error),
                duration_ms,
            },
        })
    }

    pub(super) async fn test_script(
        self: &Arc<Self>,
        session_id: &str,
        config: ResolvedConfiguration,
        ceiling: &Sandbox,
        source: String,
        state: Option<Value>,
        cancellation: CancellationToken,
    ) -> Result<Value, ToolError> {
        let start = Instant::now();
        if let Err(error) = (TaskSchedule::Script {
            source: source.clone(),
            every_seconds: 60,
            start_at: 0,
        })
        .validate()
        {
            return ScriptExecution {
                result: Err(reason(error)),
                stdout: String::new(),
                stderr: String::new(),
            }
            .report(start.elapsed())
            .map_err(failed);
        }
        let state = match state.as_ref().map(compact_script_state).transpose() {
            Ok(state) => state,
            Err(error) => {
                return ScriptExecution {
                    result: Err(error.into()),
                    stdout: String::new(),
                    stderr: String::new(),
                }
                .report(start.elapsed())
                .map_err(failed);
            }
        };
        let execution = self
            .check_automation(
                session_id,
                config,
                ceiling,
                source,
                state.as_deref(),
                cancellation,
            )
            .await?;
        execution.report(start.elapsed()).map_err(failed)
    }
}

struct ScriptExecution {
    result: Result<ScriptOutcome, String>,
    stdout: String,
    stderr: String,
}

impl ScriptExecution {
    fn report(self, duration: Duration) -> Result<Value, String> {
        let ok = self.result.is_ok();
        let mut report = match self.result {
            Ok(outcome) => {
                let mut fields =
                    serde_json::to_value(outcome.payload.unwrap_or_default()).map_err(reason)?;
                fields["triggered"] = outcome.triggered.into();
                match outcome.state_update {
                    StateUpdate::Unchanged => {}
                    StateUpdate::Clear => fields["state"] = Value::Null,
                    StateUpdate::Set(state) => {
                        fields["state"] = serde_json::from_str(&state).map_err(reason)?
                    }
                }
                fields
            }
            Err(error) => serde_json::json!({"error":error}),
        };
        report["ok"] = ok.into();
        report["stdout"] = diagnostic(&self.stdout).into();
        report["stderr"] = diagnostic(&self.stderr).into();
        report["durationMs"] = (duration.as_millis() as u64).into();
        Ok(report)
    }
}

fn diagnostic(text: &str) -> &str {
    &text[text.ceil_char_boundary(text.len().saturating_sub(8192))..]
}

fn failed(error: impl std::fmt::Display) -> ToolError {
    ToolError::Failed(error.to_string())
}

async fn run_script_with_watchdog(
    tools: Arc<dyn maka_agent_facts::tools::ToolExecutor>,
    metadata: Vec<maka_code_runtime::ToolMetadata>,
    source: String,
    prev_state: Option<&str>,
    run_cancel: CancellationToken,
    timed_out: Arc<AtomicBool>,
) -> Result<ScriptExecution, ToolError> {
    let executor = maka_js_runtime::CodeExecutor::new(CellLimits {
        timeout: SCRIPT_CPU_TIMEOUT,
        heap_bytes: SCRIPT_HEAP_BYTES,
    })
    .map_err(failed)?;
    let store = CellStore::temporary().map_err(|error| failed(error.message))?;
    let context = CellContext::new(store, metadata).map_err(|error| failed(error.message))?;
    let initial_state = match prev_state {
        Some(raw) => {
            let parsed: Value = serde_json::from_str(raw).map_err(failed)?;
            context
                .store(STATE_KEY.into(), parsed.clone())
                .map_err(|error| failed(error.message))?;
            Some(parsed)
        }
        None => None,
    };

    // Enforce wall-clock timeout by cancelling the child token and awaiting full
    // VM + tool settlement rather than dropping the future mid-flight.
    let cell = executor
        .execute_with_context(source, tools, run_cancel, context.clone())
        .await;

    let stdout = collect_text_output(&context);
    match cell {
        Ok(CellResult::Success { value, .. }) => {
            let result = parse_outcome(value, &context, initial_state.as_ref());
            Ok(ScriptExecution {
                result,
                stdout,
                stderr: String::new(),
            })
        }
        Ok(CellResult::Failure { error, .. }) => {
            let message = match error.kind {
                CellDiagnosticKind::LimitExceeded
                    if error.message.to_ascii_lowercase().contains("timeout") =>
                {
                    "Script check timed out".into()
                }
                _ => format!("Script failed: {}", diagnostic(&error.message)),
            };
            Ok(ScriptExecution {
                result: Err(message),
                stdout,
                stderr: error.message,
            })
        }
        Err(CellAbort::Cancelled) if timed_out.load(Ordering::Acquire) => Ok(ScriptExecution {
            result: Err("Script check timed out".into()),
            stdout,
            stderr: String::new(),
        }),
        Err(CellAbort::Cancelled) => Err(failed("Script check cancelled")),
        Err(CellAbort::Tool(error)) => Err(error),
        Err(error @ (CellAbort::Internal(_) | CellAbort::VmCleanupUnconfirmed(_))) => {
            Err(failed(error))
        }
    }
}

fn collect_text_output(context: &CellContext) -> String {
    let mut lines = Vec::new();
    for item in context.take_output() {
        if let CellOutput::Text { text } = item {
            lines.push(text);
        }
    }
    lines.join("\n")
}

fn parse_outcome(
    value: Value,
    context: &CellContext,
    initial_state: Option<&Value>,
) -> Result<ScriptOutcome, String> {
    const EXPECTED: &str =
        r#"Return true, false, or an object such as { trigger: true } from the script"#;
    let mut outcome = match value {
        Value::Bool(triggered) => ScriptOutcome::from(triggered),
        Value::Object(_) => serde_json::from_value::<ScriptOutcome>(value)
            .map_err(|error| format!("{EXPECTED}: {}", diagnostic(&error.to_string())))?,
        other => {
            let got = match other {
                Value::Null => "null/undefined",
                Value::Number(_) => "number",
                Value::String(_) => "string",
                Value::Array(_) => "array",
                Value::Bool(_) | Value::Object(_) => unreachable!(),
            };
            return Err(format!("{EXPECTED} (got {got})"));
        }
    };
    // Explicit `state` in the returned object takes precedence; otherwise reflect
    // mutations made through Code Mode's `store("state", value)`.
    if matches!(outcome.state_update, StateUpdate::Unchanged) {
        let current = context.load(STATE_KEY).map_err(|error| error.message)?;
        if current.as_ref() != initial_state {
            outcome.state_update = match current {
                None | Some(Value::Null) => StateUpdate::Clear,
                Some(updated) => StateUpdate::Set(
                    compact_script_state(&updated).map_err(|error| error.to_owned())?,
                ),
            };
        }
    }
    Ok(outcome)
}
