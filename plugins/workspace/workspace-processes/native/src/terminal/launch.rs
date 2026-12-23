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
use maka_plugin_core::shell_run::ShellOutput;
use maka_plugin_core::shell_run::ShellPermissions;
use maka_plugin_core::shell_run::ShellRun;
use maka_plugin_core::shell_run::ShellState;
use maka_plugin_core::shell_run::ShellVisibility;
use maka_plugin_core::terminal::TerminalSize;
use maka_plugin_core::terminal::display::Display;
impl Processes {
    pub(super) async fn terminal_start(
        &self,
        input: Start,
        context: &Context,
    ) -> Result<ResourceUpdate, ToolError> {
        if self.drain.is_cancelled() {
            return Err(failed("Process owner is draining"));
        }
        if input.command.is_some() && input.size.is_some() {
            return Err(failed("Pipe command cannot have a terminal size"));
        }
        let configuration = self
            .terminal_session(&input.session_id, true, context)
            .await?
            .configuration;
        let shell = self
            .configuration
            .runtime_policy()
            .await
            .map_err(|e| failed(e.to_string()))?
            .policy
            .shell;
        let settings = self.settings.clone();
        let state_root = self.state_root.clone();
        let captured_configuration = configuration.clone();
        let floor = context.scope().sandbox_floor().clone();
        let mut captured = tokio::task::spawn_blocking(move || {
            super::super::execute::capture(
                &captured_configuration,
                &settings,
                &state_root,
                &shell,
                &floor,
            )
        })
        .await
        .map_err(failed)??;
        // A user launch uses its configured base and the actual request floor;
        // additive Agent grants do not authorize this separate resource.
        let sandbox = captured
            .executor
            .sandbox()
            .intersect(context.scope().sandbox_floor())
            .map_err(failed)?;
        captured.executor = super::super::execute::launch_executor(
            captured.executor,
            sandbox.clone(),
            self.capture_network_route(),
        )
        .await?;
        let workspace = captured.workspace;
        let requested_cwd = input.cwd;
        let (command, source, pty, launch_cwd) =
            tokio::task::spawn_blocking(move || match input.command {
                Some(source) => {
                    let cwd = captured.executor.cwd().to_string_lossy().into_owned();
                    captured
                        .executor
                        .command_pipes(&source)
                        .map(|command| (command, source, false, cwd))
                }
                None => {
                    let base = captured.executor.cwd().to_path_buf();
                    let requested = requested_cwd
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|raw| resolve_requested_cwd(raw, &base));
                    if let Some(candidate) = requested
                        && let Ok((canonical, source, command)) =
                            captured.executor.interactive_pty_in(&candidate)
                    {
                        let cwd_str = canonical.to_string_lossy().into_owned();
                        Ok((command, source, true, cwd_str))
                    } else {
                        let cwd_str = base.to_string_lossy().into_owned();
                        captured
                            .executor
                            .interactive_pty()
                            .map(|(source, command)| (command, source, true, cwd_str))
                    }
                }
            })
            .await
            .map_err(failed)??;
        let current = self
            .terminal_session(&input.session_id, true, context)
            .await?
            .configuration;
        if current.permission_basis() != configuration.permission_basis()
            || current.workspace != configuration.workspace
        {
            return Err(failed(
                "Workspace permissions changed before terminal admission",
            ));
        }
        cancelled(&context.scope().cancellation)?;
        if self.drain.is_cancelled() {
            return Err(failed("Process owner is draining"));
        }
        let origin = context
            .operation()
            .ok_or_else(|| failed("Terminal mutation required"))?
            .operation
            .to_string();
        let size = input
            .size
            .unwrap_or(TerminalSize::new(80, 24).expect("default terminal size"));
        let at = maka_agent_authority::now();
        let record = ShellRun {
            id: format!("{}{}", self.prefix, uuid::Uuid::new_v4()),
            session_id: input.session_id,
            source_work_id: None,
            correlation: serde_json::json!({"operationId": origin}),
            visibility: if pty {
                ShellVisibility::Model
            } else {
                ShellVisibility::User
            },
            permissions: ShellPermissions {
                basis: configuration.permission_basis(),
                sandbox,
            },
            cwd: launch_cwd,
            command: source,
            started_at: at,
            updated_at: at,
            timeout_ms: None,
            revision: 1,
            state: ShellState::Starting,
            output: if pty {
                ShellOutput::Pty {
                    screen: Arc::new(Display::new(size)),
                }
            } else {
                ShellOutput::Pipes {
                    stdout: String::new(),
                    stderr: String::new(),
                    latest_stream: None,
                    stdout_truncated: false,
                    stderr_truncated: false,
                }
            },
        };
        // No await between the final canonical Session read and native acceptance.
        // After acceptance the original owner joins work even if the caller leaves.
        let custody = context.work_custody().cloned();
        let mut handle = if pty {
            self.resources
                .start_pty(record, command, size, custody, Some(workspace))
        } else {
            self.resources
                .start_pipes(record, command, custody, Some(workspace))
        }
        .map_err(|error| match error {
            ShellError::Process(error) => error,
            error => failed(error),
        })?;
        let record = tokio::select! { biased;
            _ = context.scope().cancellation.cancelled() => {
                handle.stop(); handle.drained().await.map_err(worker_error)?
            },
            ready = handle.ready() => ready.map_err(worker_error)?,
        };
        let record = if context.scope().cancellation.is_cancelled() {
            handle.stop();
            handle.drained().await.map_err(worker_error)?
        } else {
            record
        };
        snapshot((*record).clone())
    }
}

fn resolve_requested_cwd(raw: &str, base: &std::path::Path) -> std::path::PathBuf {
    #[cfg(windows)]
    let normalized = normalize_windows_shell_cwd(raw);
    #[cfg(windows)]
    let raw = normalized.as_deref().unwrap_or(raw);

    let p = std::path::Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    }
}

#[cfg(any(windows, test))]
fn normalize_windows_shell_cwd(raw: &str) -> Option<String> {
    // MSYS2 / Git Bash emits POSIX-style drive paths like `/c/Users/dev/repo` or `/c`
    // in OSC 7. Translate them to native Windows drive paths when running on a Windows Host.
    let bytes = raw.as_bytes();
    if bytes.len() >= 2
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && (bytes.len() == 2 || bytes[2] == b'/')
    {
        let drive = (bytes[1] as char).to_ascii_uppercase();
        let rest = raw.get(3..).unwrap_or("");
        let mut out = format!("{drive}:\\");
        if !rest.is_empty() {
            out.push_str(&rest.replace('/', "\\"));
        }
        return Some(out);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_msys_drive_paths_for_windows_hosts() {
        assert_eq!(
            normalize_windows_shell_cwd("/c/Users/dev/maka").as_deref(),
            Some("C:\\Users\\dev\\maka")
        );
        assert_eq!(normalize_windows_shell_cwd("/d").as_deref(), Some("D:\\"));
        assert_eq!(normalize_windows_shell_cwd("/d/").as_deref(), Some("D:\\"));
        assert_eq!(normalize_windows_shell_cwd("/tmp/maka"), None);
        assert_eq!(normalize_windows_shell_cwd("C:\\Users\\dev\\maka"), None);
    }
}
