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
use maka_agent_api::contract::WorkspaceAccess;
use maka_agent_facts::interaction::PermissionCommand;
use maka_agent_facts::interaction::{PermissionRequest, PermissionSource};
use maka_plugin_core::shell_run::ShellOutput;
use maka_plugin_core::shell_run::ShellPermissions;
use maka_plugin_core::shell_run::ShellRun;
use maka_plugin_core::shell_run::ShellState;
use maka_plugin_core::shell_run::ShellVisibility;
use maka_plugin_core::terminal::TerminalSize;
use maka_plugin_core::terminal::display::Display;
use maka_sandbox::filesystem::{Access, Rule};

pub(super) struct Captured {
    pub(super) executor: maka_process::ShellExecutor,
    pub(super) workspace: std::fs::File,
    ceiling: Sandbox,
}
pub(super) fn capture(
    configuration: &ResolvedConfiguration,
    settings: &Configuration,
    state_root: &std::path::Path,
    shell: &maka_agent_facts::configuration::policy::ShellPolicy,
    floor: &Sandbox,
) -> Result<Captured, ToolError> {
    let workspace = &configuration.workspace;
    if workspace.worktree.is_some() && !settings.isolated_workspaces {
        return Err(failed("Isolated workspace execution is not installed"));
    }
    let (path, directory, identity) =
        maka_workspace_support::capture_selected(workspace).map_err(failed)?;
    let workspace_directory = directory.try_clone().map_err(failed)?.into_std_file();
    if configuration.permissions.access == WorkspaceAccess::DangerFullAccess {
        let ceiling = Sandbox::Disabled.intersect(floor).map_err(failed)?;
        let executor = maka_process::ShellExecutor::from_directory(
            path,
            directory.into_std_file(),
            ceiling.clone(),
        )?;
        return Ok(Captured {
            executor: select_shell(platform(executor, settings, state_root), shell)?,
            workspace: workspace_directory,
            ceiling,
        });
    }
    let (base, protections) =
        maka_workspace_support::sandbox(workspace, configuration.permissions.access, state_root)
            .map_err(failed)?;
    let mut installed_filesystem = settings.filesystem.clone();
    if workspace.worktree.is_some() {
        installed_filesystem
            .rules
            .push(Rule::subtree(workspace.path.as_str(), Access::Write));
    }
    let installation = Sandbox::Managed {
        filesystem: installed_filesystem,
        network: settings.network.clone(),
    };
    let ceiling = installation
        .intersect(&protections)
        .map_err(failed)?
        .intersect(floor)
        .map_err(failed)?;
    let base = base.intersect(&ceiling).map_err(failed)?;
    maka_fs_tools::directory::open(&path, &identity).map_err(failed)?;
    let executor =
        maka_process::ShellExecutor::from_directory(path, directory.into_std_file(), base)?;
    let executor = select_shell(platform(executor, settings, state_root), shell)?;
    Ok(Captured {
        executor,
        workspace: workspace_directory,
        ceiling,
    })
}
/// Platform bootstrap shared by Session and explicitly installed setup launches.
pub(super) fn platform(
    executor: maka_process::ShellExecutor,
    settings: &Configuration,
    state_root: &std::path::Path,
) -> maka_process::ShellExecutor {
    let _ = (settings, state_root);
    #[cfg(target_os = "linux")]
    let executor = match &settings.helper {
        Some(helper) => executor.with_network_helper(helper.clone()),
        None => executor,
    };
    #[cfg(windows)]
    let executor =
        executor.with_backend(Arc::new(maka_host_runtime::sandbox::windows::Backend::new(
            state_root,
            settings.helper.as_ref().expect("validated helper"),
        )));
    executor
}

fn select_shell(
    executor: maka_process::ShellExecutor,
    shell: &maka_agent_facts::configuration::policy::ShellPolicy,
) -> Result<maka_process::ShellExecutor, ToolError> {
    let _ = shell;
    #[cfg(windows)]
    let executor = match shell.preference {
        maka_agent_facts::configuration::policy::ShellPreference::Auto => executor,
        maka_agent_facts::configuration::policy::ShellPreference::GitBash => {
            executor.with_git_bash(std::path::Path::new(&shell.executable))?
        }
    };
    Ok(executor)
}

impl Processes {
    pub(super) async fn execute(
        &self,
        mut input: Execute,
        access: &dyn NativeCallAccess,
        configuration: ResolvedConfiguration,
        floor: &Sandbox,
        cancellation: &CancellationToken,
    ) -> Result<Value, ToolError> {
        let tool = access.call();
        let requested = input
            .additional_permissions
            .take()
            .map(|permissions| PermissionRequest {
                reason: input.justification.take().expect("validated justification"),
                command: Some(PermissionCommand {
                    command: input.command.clone(),
                    cwd: configuration.workspace.path.clone(),
                }),
                permissions,
                source: PermissionSource::Processes,
            });
        let captured = self
            .prepare(
                access,
                &configuration,
                requested,
                input.shell.take(),
                floor,
                cancellation,
            )
            .await?;
        let captured = Captured {
            executor: captured.executor.with_login_shell(input.login),
            ..captured
        };
        let compiler = captured.executor.clone();
        let source = input.command.clone();
        let terminal = input.pty;
        let command = tokio::task::spawn_blocking(move || {
            if terminal {
                compiler.command_pty(&source)
            } else {
                compiler.command_pipes(&source)
            }
        })
        .await
        .map_err(failed)??;
        let current = access.current().await?;
        if current.permission_basis() != configuration.permission_basis()
            || current.workspace != configuration.workspace
        {
            return Err(failed(
                "Workspace permissions changed before process admission",
            ));
        }
        cancelled(cancellation)?;
        if !input.run_in_background {
            let output = if tool.execution.is_automation() {
                command
                    .run_owned_shell(input.timeout_ms, cancellation.clone())
                    .await?
            } else {
                command
                    .run_shell(input.timeout_ms, cancellation.clone())
                    .await?
            };
            return Ok(output.into_output(captured.executor.cwd().to_owned(), input.command));
        }
        let size = TerminalSize::new(80, 24).expect("terminal size");
        let at = maka_agent_authority::now();
        let record = ShellRun {
            id: format!("{}{}", self.prefix, uuid::Uuid::new_v4()),
            session_id: tool.execution.session_id.clone(),
            source_work_id: Some(tool.execution.run_id.to_string()),
            correlation: serde_json::json!({ "execution": tool.execution, "operationId": tool.operation_id, "toolUseId": tool.tool_use_id() }),
            visibility: ShellVisibility::Model,
            permissions: ShellPermissions {
                basis: configuration.permission_basis(),
                sandbox: captured.executor.sandbox().clone(),
            },
            cwd: configuration.workspace.path,
            command: input.command,
            started_at: at,
            updated_at: at,
            timeout_ms: input.timeout_ms,
            revision: 1,
            state: ShellState::Starting,
            output: if input.pty {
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
        let custody = tool.custody.clone();
        let mut handle = if input.pty {
            self.resources
                .start_pty(record, command, size, custody, Some(captured.workspace))
        } else {
            self.resources
                .start_pipes(record, command, custody, Some(captured.workspace))
        }
        .map_err(|error| match error {
            ShellError::Process(error) => error,
            error => failed(error),
        })?;
        let record = tokio::select! {
            biased;
            _ = cancellation.cancelled() => { handle.stop(); handle.drained().await.map_err(worker_error)? },
            ready = handle.ready() => ready.map_err(worker_error)?,
        };
        let record = if cancellation.is_cancelled() {
            handle.stop();
            handle.drained().await.map_err(worker_error)?
        } else {
            record
        };
        self.project(tool, (*record).clone(), record.state.active())
            .await
    }
}

impl Processes {
    pub(super) async fn prepare(
        &self,
        access: &dyn NativeCallAccess,
        configuration: &ResolvedConfiguration,
        requested: Option<PermissionRequest>,
        shell: Option<maka_agent_facts::configuration::policy::ShellPolicy>,
        floor: &Sandbox,
        cancellation: &CancellationToken,
    ) -> Result<Captured, ToolError> {
        let shell = match shell {
            Some(shell) => shell,
            None => {
                self.configuration
                    .runtime_policy()
                    .await
                    .map_err(|e| failed(e.to_string()))?
                    .policy
                    .shell
            }
        };
        let settings = self.settings.clone();
        let state_root = self.state_root.clone();
        let captured_configuration = configuration.clone();
        let captured_floor = floor.clone();
        let mut captured = tokio::task::spawn_blocking(move || {
            capture(
                &captured_configuration,
                &settings,
                &state_root,
                &shell,
                &captured_floor,
            )
        })
        .await
        .map_err(failed)??;
        let grants = access
            .permission_grants(
                access.target(),
                &configuration.permission_basis(),
                PermissionSource::Processes,
            )
            .await?;
        // The floor bounds grants; without one the command holds no more than its Run.
        let mut sandbox = captured
            .executor
            .sandbox()
            .intersect(access.permission_ceiling())
            .map_err(failed)?;
        for grant in grants {
            sandbox = sandbox
                .with_grant(&grant.permissions, &captured.ceiling)
                .map_err(failed)?;
        }
        if let Some(requested) = requested {
            let permissions = requested.permissions;
            let required = tokio::task::spawn_blocking(move || {
                maka_fs_tools::workspace::permissions::materialize(permissions)
            })
            .await
            .map_err(failed)?
            .map_err(failed)?;
            if !captured.ceiling.permits(&required).map_err(failed)? {
                return Err(failed(
                    "Requested access exceeds the process installation or protected workspace boundary",
                ));
            }
            if !sandbox.permits(&required).map_err(failed)? {
                let grant = maka_agent_authority::permissions::request(
                    access,
                    PermissionRequest {
                        permissions: required.clone(),
                        ..requested
                    },
                    access.target(),
                    cancellation,
                )
                .await?;
                sandbox = sandbox
                    .with_grant(&grant.permissions, &captured.ceiling)
                    .map_err(failed)?;
            }
            if !sandbox.permits(&required).map_err(failed)? {
                return Err(failed(
                    "Not all requested process permissions were approved; command was not started",
                ));
            }
        }
        let sandbox = sandbox.intersect(floor).map_err(failed)?;
        captured.executor =
            launch_executor(captured.executor, sandbox, self.capture_network_route()).await?;
        Ok(captured)
    }

    pub(super) async fn capture_network_route(&self) -> Result<maka_network::Policy, ToolError> {
        let network = self
            .configuration
            .network_configuration()
            .await
            .map_err(|_| failed("Process network configuration unavailable"))?;
        maka_network::Policy::from_host_settings(&network.proxy, network.password.as_deref())
            .await
            .map_err(|_| failed("Process network route unavailable"))
    }
}

pub(super) async fn launch_executor(
    executor: maka_process::ShellExecutor,
    sandbox: Sandbox,
    route: impl Future<Output = Result<maka_network::Policy, ToolError>>,
) -> Result<maka_process::ShellExecutor, ToolError> {
    let executor = executor.with_sandbox(sandbox);
    if executor.sandbox().uses_network_route() {
        Ok(executor.with_network_route(route.await?))
    } else {
        Ok(executor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::configuration::policy::{ShellPolicy, ShellPreference};

    #[tokio::test]
    async fn disabled_launch_runs_without_reading_network_configuration() {
        let executor =
            maka_process::ShellExecutor::new(std::env::current_dir().unwrap(), Sandbox::Disabled)
                .unwrap()
                .with_login_shell(false);
        let mut reads = 0;
        let executor =
            launch_executor(executor, Sandbox::Disabled, unavailable_network(&mut reads))
                .await
                .unwrap();
        #[cfg(unix)]
        let script = "printf proxy-not-needed";
        #[cfg(windows)]
        let script = "echo proxy-not-needed";
        let result = executor
            .command_pipes(script)
            .unwrap()
            .run_with_input(Vec::new(), 1024, 10_000, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.stdout.trim(), "proxy-not-needed");
        assert_eq!(reads, 0);
    }

    #[tokio::test]
    async fn restricted_launch_is_blocked_if_network_configuration_is_unavailable() {
        let executor =
            maka_process::ShellExecutor::new(std::env::current_dir().unwrap(), Sandbox::Disabled)
                .unwrap();
        let sandbox = Sandbox::Managed {
            filesystem: Policy::uniform(Access::Read),
            network: Network::Restricted {
                destinations: Default::default(),
            },
        };
        let mut reads = 0;
        let result = launch_executor(executor, sandbox, unavailable_network(&mut reads)).await;
        assert!(
            matches!(result, Err(ToolError::Failed(message)) if message == "Process network configuration unavailable")
        );
        assert_eq!(reads, 1);
    }

    async fn unavailable_network(reads: &mut usize) -> Result<maka_network::Policy, ToolError> {
        *reads += 1;
        Err(failed("Process network configuration unavailable"))
    }

    #[cfg(windows)]
    #[test]
    fn managed_worktree_shell_keeps_writes_inside_its_workspace() {
        use maka_fs_tools::worktree::Worktrees;
        use std::{fs, process::Command, sync::atomic::AtomicBool};

        let fixture = tempfile::tempdir().unwrap();
        let source = fixture.path().join("source");
        let state = fixture.path().join("state");
        fs::create_dir(&source).unwrap();
        for args in [
            &["init", "--quiet", "--object-format=sha1"][..],
            &[
                "-c",
                "user.name=Maka tests",
                "-c",
                "user.email=tests@maka.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--quiet",
                "--allow-empty",
                "-m",
                "base",
            ],
        ] {
            let result = Command::new("git")
                .current_dir(&source)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "NUL")
                .args(args)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }

        let worktrees = Worktrees::open(&state.join("subagent-worktrees")).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let binding = worktrees
            .plan(&source, &"a".repeat(64), cancel.clone())
            .unwrap();
        worktrees.ensure(&binding, &cancel).unwrap();
        let workspace = binding.directory().to_owned();
        let configuration: ResolvedConfiguration = serde_json::from_value(serde_json::json!({
            "title": "Worktree", "titleIsManual": false, "labels": [],
            "workspace": {"path": workspace, "worktree": binding},
            "binding": {"id": uuid::Uuid::new_v4(), "permissionEpoch": 0},
            "permissions": {"access": "workspace_write", "requestPermissions": false},
            "boundary_revision": 0
        }))
        .unwrap();
        let settings = Configuration {
            isolated_workspaces: true,
            filesystem: Policy::uniform(Access::Read),
            network: Network::Allowed,
            helper: Some(std::env::current_exe().unwrap()),
            setup_directory: None,
            session_owner: None,
        };
        let shell = ShellPolicy {
            preference: ShellPreference::Auto,
            executable: String::new(),
            titles: false,
        };
        let state = fs::canonicalize(state).unwrap();
        let captured = capture(
            &configuration,
            &settings,
            &state,
            &shell,
            &Sandbox::Disabled,
        )
        .unwrap();
        let Sandbox::Managed { filesystem, .. } = captured.executor.sandbox() else {
            panic!("expected a managed workspace sandbox");
        };
        let policy = filesystem.compile().unwrap();
        assert_eq!(
            policy.access(&captured.executor.cwd().join("output")),
            Access::Write
        );
        let state = maka_fs_tools::workspace::project::host_path(&state).unwrap();
        assert_eq!(
            policy.access(&std::path::Path::new(state).join("private")),
            Access::Deny
        );
    }

    #[test]
    fn capture_respects_managed_network_policy_across_workspace_modes() {
        let directory = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let workspace = directory.join("workspace");
        let state = directory.join("state");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        let workspace_path = std::fs::canonicalize(&workspace).unwrap();
        let state_path = std::fs::canonicalize(&state).unwrap();
        let workspace_host = maka_fs_tools::workspace::project::host_path(&workspace_path)
            .unwrap()
            .to_owned();
        let state_host = maka_fs_tools::workspace::project::host_path(&state_path)
            .unwrap()
            .to_owned();
        let settings = Configuration {
            isolated_workspaces: false,
            filesystem: Policy::uniform(Access::Write),
            network: Network::Allowed,
            helper: Some(std::env::current_exe().unwrap()),
            setup_directory: None,
            session_owner: None,
        };
        let shell = ShellPolicy {
            preference: ShellPreference::Auto,
            executable: String::new(),
            titles: false,
        };
        let config = |access: &str| -> ResolvedConfiguration {
            serde_json::from_value(serde_json::json!({
                "title": access, "titleIsManual": false, "labels": [],
                "workspace": {"path": workspace_host},
                "binding": {"id": uuid::Uuid::new_v4(), "permissionEpoch": 0},
                "permissions": {"access": access, "requestPermissions": false},
                "boundary_revision": 0
            }))
            .unwrap()
        };

        let ww = capture(
            &config("workspace_write"),
            &settings,
            &state_path,
            &shell,
            &Sandbox::Disabled,
        )
        .unwrap();
        let Sandbox::Managed {
            filesystem: ww_fs,
            network: ww_net,
        } = ww.executor.sandbox()
        else {
            panic!("expected managed sandbox for workspace_write");
        };
        assert_eq!(ww_net, &Network::Allowed);
        let compiled = ww_fs.compile().unwrap();
        let ws_policy = std::path::Path::new(&workspace_host);
        let state_policy = std::path::Path::new(&state_host);
        assert_eq!(compiled.access(&ws_policy.join("out.txt")), Access::Write);
        assert_eq!(
            compiled.access(&ws_policy.join(".git/config")),
            Access::Read
        );
        assert_eq!(compiled.access(&state_policy.join("private")), Access::Deny);
        #[cfg(unix)]
        assert_eq!(
            compiled.access(std::path::Path::new("/etc/hosts")),
            Access::Read
        );

        let ro = capture(
            &config("read_only"),
            &settings,
            &state_path,
            &shell,
            &Sandbox::Disabled,
        )
        .unwrap();
        let Sandbox::Managed {
            filesystem: ro_fs,
            network: ro_net,
        } = ro.executor.sandbox()
        else {
            panic!("expected managed sandbox for read_only");
        };
        assert_eq!(ro_net, &Network::Denied);
        assert_eq!(
            ro_fs.compile().unwrap().access(&ws_policy.join("out.txt")),
            Access::Read
        );

        let capped_allowed = Sandbox::Managed {
            filesystem: Policy::uniform(Access::Read),
            network: Network::Allowed,
        };
        let capped_denied = Sandbox::Managed {
            filesystem: Policy::uniform(Access::Read),
            network: Network::Denied,
        };
        let full_with_allowed_floor = capture(
            &config("danger_full_access"),
            &settings,
            &state_path,
            &shell,
            &capped_allowed,
        )
        .unwrap();
        assert_eq!(
            full_with_allowed_floor.executor.sandbox().network(),
            &Network::Allowed
        );
        assert_eq!(full_with_allowed_floor.ceiling.network(), &Network::Allowed);
        let full_with_denied_floor = capture(
            &config("danger_full_access"),
            &settings,
            &state_path,
            &shell,
            &capped_denied,
        )
        .unwrap();
        assert_eq!(
            full_with_denied_floor.executor.sandbox().network(),
            &Network::Denied
        );
        assert_eq!(full_with_denied_floor.ceiling.network(), &Network::Denied);
        let full_unbounded = capture(
            &config("danger_full_access"),
            &settings,
            &state_path,
            &shell,
            &Sandbox::Disabled,
        )
        .unwrap();
        assert_eq!(full_unbounded.executor.sandbox(), &Sandbox::Disabled);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn workspace_write_seatbelt_allows_network_and_blocks_outside_writes_while_read_only_denies_network()
     {
        use tokio::io::AsyncWriteExt;

        let directory = tempfile::tempdir().unwrap();
        let workspace = directory.path().join("workspace");
        let state = directory.path().join("state");
        std::fs::create_dir_all(workspace.join(".git")).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        let workspace_path = std::fs::canonicalize(&workspace).unwrap();
        let state_path = std::fs::canonicalize(&state).unwrap();
        let settings: Configuration = serde_json::from_value(serde_json::json!({
            "filesystem": {"default": "write", "rules": [], "denyGlobs": []},
            "network": "allowed",
            "helper": null
        }))
        .unwrap();
        let shell = ShellPolicy {
            preference: ShellPreference::Auto,
            executable: String::new(),
            titles: false,
        };
        let config = |access: &str| -> ResolvedConfiguration {
            serde_json::from_value(serde_json::json!({
                "title": access, "titleIsManual": false, "labels": [],
                "workspace": {"path": workspace_path},
                "binding": {"id": uuid::Uuid::new_v4(), "permissionEpoch": 0},
                "permissions": {"access": access, "requestPermissions": false},
                "boundary_revision": 0
            }))
            .unwrap()
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                if let Ok((mut socket, _)) = listener.accept().await {
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        )
                        .await;
                }
            }
        });

        let ww = capture(
            &config("workspace_write"),
            &settings,
            &state_path,
            &shell,
            &Sandbox::Disabled,
        )
        .unwrap();
        let ww_exec = ww.executor.with_login_shell(false);

        let write_in = ww_exec
            .command_pipes("printf ok > inside.txt")
            .unwrap()
            .run_shell(Some(10_000), CancellationToken::new())
            .await
            .unwrap();
        assert!(
            matches!(write_in.outcome, maka_process::ProcessOutcome::Exited(status) if status.success()),
            "{write_in:?}"
        );
        assert_eq!(
            std::fs::read_to_string(workspace_path.join("inside.txt")).unwrap(),
            "ok"
        );

        let blocked_git = ww_exec
            .command_pipes("printf blocked > .git/blocked.txt")
            .unwrap()
            .run_shell(Some(10_000), CancellationToken::new())
            .await
            .unwrap();
        assert!(
            !matches!(blocked_git.outcome, maka_process::ProcessOutcome::Exited(status) if status.success()),
            "{blocked_git:?}"
        );
        assert!(!workspace_path.join(".git/blocked.txt").exists());

        let blocked_state = ww_exec
            .command_pipes(&format!(
                "printf blocked > '{}'",
                state_path.join("blocked.txt").display()
            ))
            .unwrap()
            .run_shell(Some(10_000), CancellationToken::new())
            .await
            .unwrap();
        assert!(
            !matches!(blocked_state.outcome, maka_process::ProcessOutcome::Exited(status) if status.success()),
            "{blocked_state:?}"
        );
        assert!(!state_path.join("blocked.txt").exists());

        let curl_cmd = format!("/usr/bin/curl -sS --max-time 5 http://{addr}");
        let ww_net = ww_exec
            .command_pipes(&curl_cmd)
            .unwrap()
            .run_shell(Some(10_000), CancellationToken::new())
            .await
            .unwrap();
        assert!(
            matches!(ww_net.outcome, maka_process::ProcessOutcome::Exited(status) if status.success()),
            "{ww_net:?}"
        );
        assert_eq!(ww_net.stdout.trim(), "ok");

        let ro = capture(
            &config("read_only"),
            &settings,
            &state_path,
            &shell,
            &Sandbox::Disabled,
        )
        .unwrap();
        let ro_net = ro
            .executor
            .with_login_shell(false)
            .command_pipes(&curl_cmd)
            .unwrap()
            .run_shell(Some(10_000), CancellationToken::new())
            .await
            .unwrap();
        assert!(
            !matches!(ro_net.outcome, maka_process::ProcessOutcome::Exited(status) if status.success()),
            "{ro_net:?}"
        );

        server.abort();
    }

    #[tokio::test]
    async fn prepare_skips_network_approval_in_workspace_write_and_enforces_run_ceiling() {
        use futures_util::future::BoxFuture;
        use maka_agent_authority::computer::{NativeCallAccess, RoomResource};
        use maka_agent_authority::permissions::{Access as PermissionAccess, PermissionGrant};
        use maka_agent_facts::durable::{
            AuthorizationObligation, ExecutionIdentity, ModelAttemptId, RunId, RunOwner, ToolKey,
        };
        use maka_agent_facts::interaction::{InteractionOutcome, InteractionRecord};
        use maka_agent_facts::language::Language;
        use maka_agent_facts::tool_call::ToolCallIdentity;
        use maka_agent_facts::tools::ToolCallContext;
        use maka_agent_ports::execution::Interactions;
        use maka_config::ConfigurationStore;
        use maka_event_log::{
            ROOT_MIGRATIONS, RootStore,
            root::{RootNamespaces, RootOwner},
        };
        use maka_plugin_core::operation::RecoveryRef;
        use tokio::sync::watch;

        struct StubAccess {
            tool: ToolCallContext,
            run_owner: RunOwner,
            target: AuthorizationObligation,
            resolved: ResolvedConfiguration,
            ceiling: Sandbox,
            changes_tx: watch::Sender<()>,
        }
        impl Interactions for StubAccess {
            fn execution(&self) -> &ExecutionIdentity {
                &self.tool.execution
            }
            fn changes(&self) -> Result<watch::Receiver<()>, String> {
                Ok(self.changes_tx.subscribe())
            }
            fn read<'a>(
                &'a self,
                _: &'a str,
            ) -> BoxFuture<'a, Result<Option<InteractionRecord>, String>> {
                Box::pin(async { Ok(None) })
            }
            fn establish<'a>(
                &'a self,
                _: &'a InteractionRecord,
            ) -> BoxFuture<'a, Result<InteractionRecord, String>> {
                panic!("unexpected approval interaction established");
            }
            fn commit_outcome<'a>(
                &'a self,
                _: &'a str,
                _: InteractionOutcome,
            ) -> BoxFuture<'a, Result<InteractionRecord, String>> {
                Box::pin(async { Err("unused".into()) })
            }
        }
        impl PermissionAccess for StubAccess {
            fn permission_request_original(&self) -> Result<Option<&RecoveryRef>, ToolError> {
                Ok(None)
            }
            fn live_configuration(
                &self,
            ) -> BoxFuture<'_, Result<ResolvedConfiguration, ToolError>> {
                let resolved = self.resolved.clone();
                Box::pin(async move { Ok(resolved) })
            }
            fn permission_grants<'a>(
                &'a self,
                _: &'a AuthorizationObligation,
                _: &'a maka_sandbox::workspace::PermissionBasis,
                _: PermissionSource,
            ) -> BoxFuture<'a, Result<Vec<PermissionGrant>, ToolError>> {
                Box::pin(async { Ok(Vec::new()) })
            }
        }
        impl NativeCallAccess for StubAccess {
            fn read_joined_room<'a>(
                &'a self,
                _: &'a maka_agent_facts::read::QualifiedResourceAddress,
                _: &'a Context,
            ) -> BoxFuture<'a, Result<Option<RoomResource>, ToolError>> {
                Box::pin(async { Ok(None) })
            }
            fn call(&self) -> &ToolCallContext {
                &self.tool
            }
            fn run_owner(&self) -> &RunOwner {
                &self.run_owner
            }
            fn target(&self) -> &AuthorizationObligation {
                &self.target
            }
            fn language(&self) -> Language {
                Language::EN
            }
            fn current(&self) -> BoxFuture<'_, Result<ResolvedConfiguration, ToolError>> {
                let resolved = self.resolved.clone();
                Box::pin(async move { Ok(resolved) })
            }
            fn permission_ceiling(&self) -> &Sandbox {
                &self.ceiling
            }
            fn file_approval_base(&self) -> Option<&Sandbox> {
                None
            }
            fn bind_original<'a>(
                &'a self,
                _: &'a Context,
            ) -> BoxFuture<'a, Result<RecoveryRef, ToolError>> {
                Box::pin(async { Err(failed("unused")) })
            }
            fn authorize_session_read<'a>(
                &'a self,
                _: &'a str,
                _: &'a Context,
            ) -> BoxFuture<'a, Result<(), ToolError>> {
                Box::pin(async { Ok(()) })
            }
            fn render_session_resource<'a>(
                &'a self,
                _: &'a str,
                _: Option<u64>,
                _: Option<&'a str>,
                _: &'a Context,
            ) -> BoxFuture<
                'a,
                Result<maka_agent_authority::computer::RenderedSessionResource, ToolError>,
            > {
                Box::pin(async {
                    Ok(maka_agent_authority::computer::RenderedSessionResource::default())
                })
            }
            fn read_external_history<'a>(
                &'a self,
                _: &'a str,
                _: &'a maka_agent_facts::read::ReadRequest,
                _: usize,
                _: &'a Context,
            ) -> BoxFuture<'a, Result<maka_agent_facts::read::ReadPage, ToolError>> {
                Box::pin(async { Err(failed("unused")) })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        let state = dir.path().join("state");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        let workspace_path = std::fs::canonicalize(&workspace).unwrap();
        let state_path = std::fs::canonicalize(&state).unwrap();
        let workspace_host = maka_fs_tools::workspace::project::host_path(&workspace_path)
            .unwrap()
            .to_owned();

        let namespaces = RootNamespaces::for_current_account().unwrap();
        let owner = Arc::new(RootOwner::create(&state_path, &namespaces).unwrap());
        let store = Arc::new(
            RootStore::open(owner.clone(), ROOT_MIGRATIONS)
                .await
                .unwrap(),
        );
        let configuration = Arc::new(ConfigurationStore::for_root(owner).await.unwrap());
        let drain = CancellationToken::new();
        let processes = Processes {
            store: store.clone(),
            configuration,
            settings: Configuration {
                isolated_workspaces: false,
                filesystem: Policy::uniform(Access::Write),
                network: Network::Allowed,
                helper: Some(std::env::current_exe().unwrap()),
                setup_directory: None,
                session_owner: None,
            },
            state_root: state_path.clone(),
            prefix: "proc_".into(),
            session_prefix: None,
            controllers: Arc::default(),
            resources: ShellResources::new(store, drain.clone()),
            drain,
            protocol: Default::default(),
            setup: None,
        };
        let shell = ShellPolicy {
            preference: ShellPreference::Auto,
            executable: String::new(),
            titles: false,
        };
        let make_config = |access: &str| -> ResolvedConfiguration {
            serde_json::from_value(serde_json::json!({
                "title": access, "titleIsManual": false, "labels": [],
                "workspace": {"path": workspace_host},
                "binding": {"id": uuid::Uuid::new_v4(), "permissionEpoch": 0},
                "permissions": {"access": access, "requestPermissions": false},
                "boundary_revision": 0
            }))
            .unwrap()
        };
        let make_access = |resolved: ResolvedConfiguration, ceiling: Sandbox| -> StubAccess {
            let execution = ExecutionIdentity {
                session_id: "sess-test".into(),
                turn_id: "turn-1".into(),
                run_id: RunId::new(),
            };
            let (changes_tx, _) = watch::channel(());
            StubAccess {
                tool: ToolCallContext {
                    execution: execution.clone(),
                    operation_id: "op-1".into(),
                    call: ToolCallIdentity::standalone("call-1".into()),
                    custody: None,
                },
                run_owner: RunOwner {
                    deployment: uuid::Uuid::new_v4(),
                    namespace: maka_plugin_core::composition::InstanceId(Vec::new()),
                },
                target: AuthorizationObligation::Tool {
                    tool: ToolKey {
                        attempt: ModelAttemptId::new(),
                        call: "call-1".into(),
                    },
                },
                resolved,
                ceiling,
                changes_tx,
            }
        };
        let net_request = || PermissionRequest {
            reason: "Allow curl".into(),
            command: Some(PermissionCommand {
                command: "curl https://example.com".into(),
                cwd: workspace_host.clone(),
            }),
            permissions: maka_sandbox::grant::Permissions {
                filesystem: Vec::new(),
                network: Network::Allowed,
            },
            source: PermissionSource::Processes,
        };

        let ww_cfg = make_config("workspace_write");
        let (ww_sandbox, _) = maka_workspace_support::sandbox(
            &ww_cfg.workspace,
            WorkspaceAccess::WorkspaceWrite,
            &state_path,
        )
        .unwrap();
        let ww_access = make_access(ww_cfg.clone(), ww_sandbox.clone());
        let prepared_ww = processes
            .prepare(
                &ww_access,
                &ww_cfg,
                Some(net_request()),
                Some(shell.clone()),
                &ww_sandbox,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(prepared_ww.executor.sandbox().network(), &Network::Allowed);

        let ro_cfg = make_config("read_only");
        let (ro_sandbox, _) = maka_workspace_support::sandbox(
            &ro_cfg.workspace,
            WorkspaceAccess::ReadOnly,
            &state_path,
        )
        .unwrap();
        let ro_floor = Sandbox::Managed {
            filesystem: Policy::uniform(Access::Read),
            network: Network::Allowed,
        };
        let ro_access = make_access(ro_cfg.clone(), ro_sandbox.clone());
        let err = processes
            .prepare(
                &ro_access,
                &ro_cfg,
                Some(net_request()),
                Some(shell.clone()),
                &ro_floor,
                &CancellationToken::new(),
            )
            .await
            .err()
            .expect("read_only must still require network approval");
        assert!(
            err.to_string()
                .contains(maka_agent_authority::permissions::REQUESTS_DISABLED),
            "unexpected error: {err}"
        );

        let full_cfg = make_config("danger_full_access");
        let full_ro_access = make_access(full_cfg.clone(), ro_sandbox);
        let prepared_full_ro = processes
            .prepare(
                &full_ro_access,
                &full_cfg,
                None,
                Some(shell.clone()),
                &ro_floor,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            prepared_full_ro.executor.sandbox().network(),
            &Network::Denied
        );

        let full_ww_access = make_access(full_cfg.clone(), ww_sandbox.clone());
        let prepared_full_ww = processes
            .prepare(
                &full_ww_access,
                &full_cfg,
                None,
                Some(shell),
                &ww_sandbox,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            prepared_full_ww.executor.sandbox().network(),
            &Network::Allowed
        );

        #[cfg(unix)]
        {
            use maka_agent_facts::cells::CellId;

            let mut access = make_access(full_cfg.clone(), Sandbox::Disabled);
            access.tool.execution =
                ExecutionIdentity::automation("sess-test".into(), CellId::new());
            let input = serde_json::json!({
                "command": "sleep 15 & echo $!",
                "login": false,
                "timeout_ms": 30_000
            });
            let output = processes
                .execute(
                    Execute::parse(input).unwrap(),
                    &access,
                    full_cfg,
                    &Sandbox::Disabled,
                    &CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(output["exitCode"], 0);
            let stdout = output["output"]["stdout"].as_str().unwrap();
            let pid: std::num::NonZeroU32 = stdout.trim().parse().unwrap();
            let check = tokio::process::Command::new("/bin/kill")
                .args(["-0", &pid.to_string()])
                .output()
                .await
                .unwrap();
            assert_eq!(check.status.code(), Some(1), "child {pid}: {check:?}");
        }
    }
}
