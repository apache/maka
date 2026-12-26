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
use maka_agent_api::{executor::ExternalRuntime, external::ExternalUsageLimits};

impl Owner {
    async fn inspect_external(
        &self,
        cwd: String,
        request: serde_json::Value,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<Option<serde_json::Value>, String> {
        let mut ticket = scope
            .resources
            .reserve()
            .map_err(|error| error.to_string())?;
        ticket.start();
        let result = self
            .executors
            .external_query(cwd, request, scope.cancellation.clone())
            .await;
        ticket.complete(
            if matches!(
                result,
                Err(maka_agent_ports::executor::Error::CleanupUnconfirmed)
            ) {
                Err("Native CLI query cleanup is unconfirmed".into())
            } else {
                Ok(())
            },
        );
        result.map_err(|error| error.to_string())
    }

    pub(crate) async fn external_usage_limits(
        &self,
        runtime: String,
        refresh: bool,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<serde_json::Value, String> {
        let encode = |result| serde_json::to_value(result).map_err(|error| error.to_string());
        let Ok(parsed) = ExternalRuntime::parse(&runtime) else {
            return encode(ExternalUsageLimits::Unsupported);
        };
        let supports_usage = match &parsed {
            ExternalRuntime::Native(native) => native.reports_usage_limits(),
            ExternalRuntime::Acp(_) => true,
        };
        if !supports_usage
            || !self
                .settings
                .external
                .as_ref()
                .is_some_and(|config| config.runtime_enabled(&parsed))
        {
            return encode(ExternalUsageLimits::Unsupported);
        }
        let cwd = self.external_cwd().await?.or_else(|| {
            self.home
                .as_deref()
                .and_then(std::path::Path::to_str)
                .map(str::to_owned)
        });
        let Some(cwd) = cwd else {
            return encode(ExternalUsageLimits::Unavailable);
        };
        match self
            .inspect_external(
                cwd,
                serde_json::json!({"kind":"usage_limits", "runtime":parsed.as_str(), "refresh":refresh}),
                scope,
            )
            .await
        {
            Ok(Some(value)) => Ok(value),
            Ok(None) => encode(ExternalUsageLimits::Unsupported),
            Err(error) => {
                tracing::debug!(%error, runtime = parsed.as_str(), "External usage query failed");
                encode(ExternalUsageLimits::Unavailable)
            }
        }
    }

    pub(crate) async fn external_agents(
        &self,
        inspect: bool,
        refresh: bool,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<maka_agent_api::external::ExternalAgents, String> {
        use maka_agent_api::external::{ConfigurationTarget, ExternalAgents, ExternalAgentsState};
        let target = ConfigurationTarget {
            source: self.data_source.clone(),
            path: vec!["external".into()],
        };
        let state = if !self.executors.contains("external") {
            ExternalAgentsState::Disabled
        } else if inspect {
            ExternalAgentsState::Enabled
        } else {
            match self.external_cwd().await {
                Ok(None) => ExternalAgentsState::WorkspaceRequired,
                Err(message) => ExternalAgentsState::Unavailable { message },
                Ok(Some(cwd)) => {
                    let result = self
                        .inspect_external(
                            cwd,
                            serde_json::json!({"kind":"status", "refresh":refresh}),
                            scope,
                        )
                        .await;
                    match result {
                        Ok(Some(value)) => match serde_json::from_value(value) {
                            Ok(runtimes) => ExternalAgentsState::Ready { runtimes },
                            Err(error) => ExternalAgentsState::Unavailable {
                                message: format!("Invalid Native CLI status: {error}"),
                            },
                        },
                        Ok(None) => ExternalAgentsState::Disabled,
                        Err(message) => ExternalAgentsState::Unavailable { message },
                    }
                }
            }
        };
        Ok(ExternalAgents {
            target,
            configured: self.settings.external.is_some(),
            runtimes: maka_agent_api::external::runtime_options(self.settings.external.as_ref()),
            state,
        })
    }

    pub(crate) async fn external_acp_candidates(
        &self,
        probe: bool,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<maka_agent_api::external::ExternalAcpCandidates, String> {
        let cwd = std::env::temp_dir().to_string_lossy().into_owned();
        let mut ticket = scope
            .resources
            .reserve()
            .map_err(|error| error.to_string())?;
        ticket.start();
        let outcome = if probe {
            self.verified_acp_candidates(cwd.clone(), scope.cancellation.clone())
                .await
        } else {
            crate::executor::external::acp_candidates(cwd.clone(), scope.cancellation.clone())
                .await
                .map(|candidates| crate::executor::external::AcpProbeOutcome {
                    candidates,
                    ..Default::default()
                })
                .map_err(|error| error.to_string())
        };
        let cleanup_unconfirmed = match &outcome {
            Ok(outcome) => outcome.cleanup_unconfirmed,
            Err(_) => false,
        };
        let response = match outcome {
            Ok(outcome) if outcome.cleanup_unconfirmed => {
                Err("ACP candidate probe cleanup is unconfirmed".into())
            }
            Ok(outcome) => {
                if let Some(error) = outcome.error {
                    Err(error)
                } else {
                    let empty = std::collections::BTreeMap::new();
                    let configured = self
                        .settings
                        .external
                        .as_ref()
                        .map_or(&empty, |configuration| &configuration.acp_agents);
                    let candidates = crate::executor::external::mark_configured(
                        outcome.candidates,
                        configured,
                        &cwd,
                    )
                    .await;
                    Ok(maka_agent_api::external::ExternalAcpCandidates { candidates })
                }
            }
            Err(error) => Err(error),
        };
        ticket.complete(if cleanup_unconfirmed {
            Err("ACP candidate probe cleanup is unconfirmed".into())
        } else {
            Ok(())
        });
        response
    }

    pub(crate) async fn test_external_acp_agent(
        &self,
        input: maka_agent_api::external::ExternalAcpTestRead,
        remote_caller: Option<&str>,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<maka_agent_api::external::ExternalAcpTestResult, String> {
        if scope.identity.agent().is_some() {
            return Err("ACP connection test cannot be invoked by an agent".into());
        }
        if remote_caller.is_some()
            || matches!(
                scope.identity,
                maka_capabilities::call::Identity::Remote { .. }
            )
        {
            return Err("ACP connection test requires a local caller".into());
        }
        if self.store.checkpoint_execution().is_some() {
            return Err("ACP connection test is unavailable during checkpoint execution".into());
        }
        {
            let runs = self.runs.state().await;
            if runs.closing || self.stop.is_cancelled() {
                return Err("agent_closed".into());
            }
        }
        input.validate()?;
        let command = input.as_command();
        let cwd = match self.external_cwd().await? {
            Some(cwd) => cwd,
            None if uses_relative_command_context(&command) => {
                return Ok(maka_agent_api::external::ExternalAcpTestResult::Failed {
                    detail: "Choose a workspace to test a relative executable or PATH entry."
                        .into(),
                });
            }
            None => std::env::temp_dir().to_string_lossy().into_owned(),
        };
        let cancel = self.stop.child_token();
        let stop_watch = scope.cancellation.clone();
        let cancel_forward = cancel.clone();
        let forward_guard = AbortOnDrop(
            tokio::spawn(async move {
                stop_watch.cancelled().await;
                cancel_forward.cancel();
            })
            .abort_handle(),
        );
        let id = self
            .acp_connection_test_next
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        {
            let mut slot = self.acp_connection_test.lock().await;
            if let Some((_, previous)) = slot.replace((id, cancel.clone())) {
                previous.cancel();
            }
        }
        let mut ticket = scope
            .resources
            .reserve()
            .map_err(|error| error.to_string())?;
        ticket.start();
        let result =
            crate::executor::external::test_custom_acp_connection(&command, &cwd, cancel).await;
        {
            let mut slot = self.acp_connection_test.lock().await;
            if slot
                .as_ref()
                .is_some_and(|(current_id, _)| *current_id == id)
            {
                *slot = None;
            }
        }
        drop(forward_guard);
        ticket.complete(
            if matches!(
                result,
                Err(maka_agent_ports::executor::Error::CleanupUnconfirmed)
            ) {
                Err("ACP connection test cleanup is unconfirmed".into())
            } else {
                Ok(())
            },
        );
        result.map_err(|error| error.to_string())
    }

    async fn verified_acp_candidates(
        &self,
        cwd: String,
        cancellation: CancellationToken,
    ) -> Result<crate::executor::external::AcpProbeOutcome, String> {
        let waiter = {
            let mut slot = self.acp_probe.lock().await;
            let existing = slot.as_ref().and_then(|probe| {
                crate::executor::external::AcpProbeWaiter::try_join(probe.clone())
            });
            if let Some(waiter) = existing {
                waiter
            } else {
                let generation = self
                    .acp_probe_next
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    + 1;
                let (probe, waiter) = crate::executor::external::start_acp_probe(
                    &self.acp_probe,
                    generation,
                    cwd,
                    self.stop.child_token(),
                );
                *slot = Some(probe);
                waiter
            }
        };
        waiter.wait(&cancellation).await
    }
}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn uses_relative_command_context(command: &maka_agent_api::executor::NativeCommand) -> bool {
    let executable = std::path::Path::new(&command.executable);
    if !executable.is_absolute() && executable.components().count() > 1 {
        return true;
    }
    if executable.is_absolute() {
        return false;
    }
    let configured_path = {
        #[cfg(windows)]
        {
            command
                .env
                .iter()
                .rfind(|(key, _)| key.eq_ignore_ascii_case("PATH"))
                .map(|(_, value)| value.as_str())
        }
        #[cfg(not(windows))]
        {
            command.env.get("PATH").map(String::as_str)
        }
    };
    configured_path.is_some_and(|raw| {
        std::env::split_paths(raw).any(|dir| !dir.as_os_str().is_empty() && !dir.is_absolute())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner::settings_test_support::{Boundary, Script, mock_ai};
    use maka_agent_api::external::{ExternalAcpTestRead, ExternalAcpTestResult};
    use maka_capabilities::call::{Identity, Issuer};
    use serde_json::json;

    fn sample_read(executable: &str, args: Vec<String>) -> ExternalAcpTestRead {
        ExternalAcpTestRead {
            executable: executable.into(),
            args,
            env: BTreeMap::new(),
        }
    }

    #[test]
    fn uses_relative_command_context_detects_relative_executable_and_path() {
        let rel_exe = maka_agent_api::executor::NativeCommand {
            executable: "./bin/agent".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
        };
        assert!(uses_relative_command_context(&rel_exe));

        let rel_path = maka_agent_api::executor::NativeCommand {
            executable: "agent".into(),
            args: Vec::new(),
            env: BTreeMap::from([("PATH".into(), "./bin".into())]),
        };
        assert!(uses_relative_command_context(&rel_path));

        let bare_system = maka_agent_api::executor::NativeCommand {
            executable: "agent".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
        };
        assert!(!uses_relative_command_context(&bare_system));

        let abs_dir = std::env::temp_dir();
        let abs_exe = maka_agent_api::executor::NativeCommand {
            executable: abs_dir.join("agent").to_string_lossy().into_owned(),
            args: Vec::new(),
            env: BTreeMap::from([("PATH".into(), "./bin".into())]),
        };
        assert!(!uses_relative_command_context(&abs_exe));
    }

    #[tokio::test]
    async fn test_external_acp_agent_rejects_agent_and_remote_callers() {
        let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { None }).await;
        let boundary = Boundary::open_with_external(mock, Some(json!({}))).await;
        let issuer = Issuer::default();

        let agent_scope = issuer
            .issue(
                Identity::Agent {
                    execution: ExecutionIdentity {
                        session_id: "s-1".into(),
                        turn_id: "t-1".into(),
                        run_id: maka_agent_facts::durable::RunId::new(),
                    },
                    operation_id: None,
                },
                CancellationToken::new(),
            )
            .expect("agent scope");
        let agent_err = boundary
            .owner
            .test_external_acp_agent(sample_read("node", Vec::new()), None, &agent_scope)
            .await
            .expect_err("agent identity must be rejected");
        assert!(agent_err.contains("agent"), "unexpected error: {agent_err}");

        let user_scope = issuer
            .issue(Identity::Native, CancellationToken::new())
            .expect("native scope");
        let remote_err = boundary
            .owner
            .test_external_acp_agent(
                sample_read("node", Vec::new()),
                Some("remote-root"),
                &user_scope,
            )
            .await
            .expect_err("remote caller must be rejected");
        assert!(
            remote_err.contains("local caller"),
            "unexpected error: {remote_err}"
        );

        let remote_identity_scope = issuer
            .issue(
                Identity::Remote {
                    request_id: Uuid::new_v4(),
                },
                CancellationToken::new(),
            )
            .expect("remote identity scope");
        let remote_id_err = boundary
            .owner
            .test_external_acp_agent(
                sample_read("node", Vec::new()),
                None,
                &remote_identity_scope,
            )
            .await
            .expect_err("remote identity must be rejected");
        assert!(
            remote_id_err.contains("local caller"),
            "unexpected error: {remote_id_err}"
        );

        boundary.shutdown().await;
    }

    #[tokio::test]
    async fn test_external_acp_agent_preempts_and_cancels_in_flight_process() {
        let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { None }).await;
        // Also verifies Test connection works before any external runtime is enabled.
        let boundary = Boundary::open_with_external(mock, None).await;
        let issuer = Issuer::default();

        let dir = tempfile::TempDir::new().expect("temp dir");
        let started = dir.path().join("started");
        let hang_script = dir.path().join("hang.cjs");
        std::fs::write(
            &hang_script,
            format!(
                "const fs = require('fs');\nfs.writeFileSync({}, String(process.pid));\nsetInterval(() => {{}}, 10000);\n",
                serde_json::to_string(&started.to_string_lossy().into_owned()).unwrap()
            ),
        )
        .expect("write hang script");

        let first_scope = issuer
            .issue(Identity::Native, CancellationToken::new())
            .expect("first scope");
        let owner = boundary.owner.clone();
        let first_input = sample_read("node", vec![hang_script.to_string_lossy().into_owned()]);
        let first_task = tokio::spawn(async move {
            owner
                .test_external_acp_agent(first_input, None, &first_scope)
                .await
        });

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !started.exists() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(started.exists(), "hanging ACP probe did not spawn");

        let second_scope = issuer
            .issue(Identity::Native, CancellationToken::new())
            .expect("second scope");
        let second = boundary
            .owner
            .test_external_acp_agent(
                sample_read("maka-missing-acp-executable-preempt-test", Vec::new()),
                None,
                &second_scope,
            )
            .await
            .expect("second test should complete");
        assert_eq!(second, ExternalAcpTestResult::NotFound);

        let first_res = tokio::time::timeout(Duration::from_secs(5), first_task)
            .await
            .expect("preempted first test should abort promptly")
            .expect("first task join");
        assert!(
            first_res.is_err(),
            "preempted test should return cancelled error, got {first_res:?}"
        );

        let cancel_started = dir.path().join("cancel-started");
        let cancel_script = dir.path().join("cancel-hang.cjs");
        std::fs::write(
            &cancel_script,
            format!(
                "const fs = require('fs');\nfs.writeFileSync({}, String(process.pid));\nsetInterval(() => {{}}, 10000);\n",
                serde_json::to_string(&cancel_started.to_string_lossy().into_owned()).unwrap()
            ),
        )
        .expect("write cancel hang script");

        let scope_cancel = CancellationToken::new();
        let cancel_scope = issuer
            .issue(Identity::Native, scope_cancel.clone())
            .expect("cancel scope");
        let owner2 = boundary.owner.clone();
        let cancel_input = sample_read("node", vec![cancel_script.to_string_lossy().into_owned()]);
        let cancel_task = tokio::spawn(async move {
            owner2
                .test_external_acp_agent(cancel_input, None, &cancel_scope)
                .await
        });

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !cancel_started.exists() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            cancel_started.exists(),
            "second hanging probe did not spawn"
        );
        scope_cancel.cancel();

        let cancel_res = tokio::time::timeout(Duration::from_secs(5), cancel_task)
            .await
            .expect("cancelled test should abort promptly")
            .expect("cancel task join");
        assert!(
            cancel_res.is_err(),
            "cancelled test should fail with cancellation, got {cancel_res:?}"
        );

        boundary.shutdown().await;
    }
}
