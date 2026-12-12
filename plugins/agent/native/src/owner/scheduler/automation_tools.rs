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

//! Non-interactive, Run-free ToolExecutor for Code Mode automation trigger scripts.

use super::*;
use crate::contract::{SessionListInput, SessionReadInput, SessionToolScope};
use crate::mcp::LiveBinding;
use crate::tools::AutomationOperation;
use futures_util::future::BoxFuture;
use maka_agent_facts::tools::{ToolError, ToolExecutor, ToolFuture};
use maka_capabilities::call::Attachments;
use maka_capabilities::call::{Identity, Scope};
use maka_capabilities::http::Error as HttpError;
use maka_code_runtime::ToolMetadata;
use maka_fs_tools::{
    EDIT_NAME, MutationExecutor, PATCH_NAME, READ_NAME, ReadExecutor, ReadOutput, ReadScope,
    WRITE_NAME, WriteCoordinator, WriteScope,
};
use maka_host_runtime::http::{Authority, Http, Worker};
use maka_host_runtime::shell::request::Execute as ShellExecute;
use maka_process::{SHELL_NAME, ShellExecutor};
use maka_sandbox::{Destination, Sandbox};
use maka_workspace_api::{files::FileResult, processes::ProcessResult};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

const APPLY_PATCH_NAME: &str = "ApplyPatch";
const WEB_FETCH_NAME: &str = "WebFetch";
const SESSION_LIST_NAME: &str = "SessionList";
const SESSION_READ_NAME: &str = "SessionRead";
const RECALL_NAME: &str = "Recall";
const RECALL_MORE_NAME: &str = "RecallMore";
const MAX_SHELL_TIMEOUT_MS: u64 = 30_000;

#[derive(Clone)]
struct WebFetchBinding {
    target: maka_host_runtime::application::ServiceTarget,
    basis: maka_web_api::contract::Basis,
}

pub(super) struct AutomationTools {
    owner: Arc<Owner>,
    session_id: String,
    cwd: PathBuf,
    sandbox: Sandbox,
    read: Option<ReadExecutor>,
    mutation: Option<Arc<MutationExecutor>>,
    shell: Option<Result<ShellExecutor, String>>,
    shell_titles: bool,
    allow_write: bool,
    allow_edit: bool,
    allow_apply_patch: bool,
    web_fetch: Option<WebFetchBinding>,
    allow_session_list: bool,
    allow_session_read: bool,
    allow_recall: bool,
    allow_recall_more: bool,
    mcp: BTreeMap<String, LiveBinding>,
    mcp_tools: Option<crate::tools::Declarations>,
    names: Vec<String>,
}

impl AutomationTools {
    pub(super) async fn build(
        owner: &Arc<Owner>,
        session_id: &str,
        config: &ResolvedConfiguration,
        ceiling: &Sandbox,
        cancellation: &CancellationToken,
    ) -> Result<(Arc<Self>, Vec<ToolMetadata>), ToolError> {
        if cancellation.is_cancelled() {
            return Err(failed("Script check cancelled"));
        }
        let sandbox = owner
            .capture_sandbox(config, ceiling)
            .await
            .map_err(failed)?;
        let (path, directory, _) =
            workspace::open_workspace_observation(&config.workspace, &owner.managed_worktrees)
                .await
                .map_err(failed)?;

        // Enforce explicit session narrowing and checkpoint tool ceilings without
        // applying Bot coordination-only role narrowing (Bot automations still
        // monitor files, commands, and MCP within the session's sandbox).
        let admitted = intersect_tools(
            config.tools.clone(),
            owner
                .store
                .checkpoint_execution()
                .and_then(|e| e.grant().permissions.tools.clone()),
        );
        let in_admitted = |name: &str| {
            admitted
                .as_deref()
                .is_none_or(|tools| tools.iter().any(|allowed| allowed == name))
        };
        let service_preapproved = |name: &str, operation: AutomationOperation| {
            if !in_admitted(name) {
                return None;
            }
            owner
                .tool_basis
                .iter()
                .find(|tool| tool.matches_automation(name, operation))
        };
        let builtin_allowed = |name: &str| in_admitted(name) && owner.tools.contains(name);

        let fs_policy = match &sandbox {
            Sandbox::Managed { filesystem, .. } => {
                Some(Arc::new(filesystem.compile().map_err(failed)?))
            }
            Sandbox::Disabled => None,
            Sandbox::External { .. } => {
                return Err(failed(
                    "External sandbox delegation is unavailable for automation scripts",
                ));
            }
        };

        let mut names = Vec::new();
        let mut metadata = Vec::new();

        let read = if service_preapproved(READ_NAME, AutomationOperation::Read).is_some() {
            let cwd = path.clone();
            let executor = if let Some(policy) = fs_policy.clone() {
                let dir = directory.try_clone().map_err(failed)?;
                tokio::task::spawn_blocking(move || {
                    ReadExecutor::from_directory(cwd, dir, Some(policy))
                })
                .await
                .map_err(failed)??
            } else {
                tokio::task::spawn_blocking(move || ReadExecutor::new(cwd, ReadScope::Unrestricted))
                    .await
                    .map_err(failed)??
            };
            register_owner_tool(owner, READ_NAME, &mut names, &mut metadata)?;
            Some(executor)
        } else {
            None
        };

        let can_write = config.permissions.access != WorkspaceAccess::ReadOnly;
        let allow_write =
            can_write && service_preapproved(WRITE_NAME, AutomationOperation::Write).is_some();
        let allow_edit =
            can_write && service_preapproved(EDIT_NAME, AutomationOperation::Edit).is_some();
        let allow_apply_patch = can_write
            && service_preapproved(APPLY_PATCH_NAME, AutomationOperation::ApplyPatch).is_some();
        let mutation = if allow_write || allow_edit || allow_apply_patch {
            let cwd = path.clone();
            let executor = if let Some(policy) = fs_policy.clone() {
                let dir = directory.try_clone().map_err(failed)?;
                tokio::task::spawn_blocking(move || {
                    MutationExecutor::from_directory(
                        cwd,
                        dir,
                        WriteCoordinator::shared(),
                        Some(policy),
                    )
                })
                .await
                .map_err(failed)??
            } else {
                tokio::task::spawn_blocking(move || {
                    MutationExecutor::new(cwd, WriteScope::Unrestricted, WriteCoordinator::shared())
                })
                .await
                .map_err(failed)??
            };
            if allow_write {
                register_owner_tool(owner, WRITE_NAME, &mut names, &mut metadata)?;
            }
            if allow_edit {
                register_owner_tool(owner, EDIT_NAME, &mut names, &mut metadata)?;
            }
            if allow_apply_patch {
                register_owner_tool(owner, APPLY_PATCH_NAME, &mut names, &mut metadata)?;
            }
            Some(Arc::new(executor))
        } else {
            None
        };

        let mut shell_titles = true;
        let shell = if service_preapproved(SHELL_NAME, AutomationOperation::Shell).is_some() {
            let shell_policy = owner
                .configuration
                .runtime_policy()
                .await
                .map_err(failed)?
                .policy
                .shell;
            shell_titles = shell_policy.titles;
            let cwd = path.clone();
            let shell_sandbox = sandbox.clone();
            let spawn_policy = shell_policy.clone();
            let built = tokio::task::spawn_blocking(move || {
                let executor =
                    ShellExecutor::from_directory(cwd, directory.into_std_file(), shell_sandbox)?;
                Ok::<_, ToolError>(select_shell(executor, &spawn_policy))
            })
            .await
            .map_err(failed)??;
            let (executor, available) = match built {
                Ok(executor) => {
                    let executor = if executor.sandbox().uses_network_route() {
                        let network = owner
                            .configuration
                            .network_configuration()
                            .await
                            .map_err(failed)?;
                        let route = maka_network::Policy::from_host_settings(
                            &network.proxy,
                            network.password.as_deref(),
                        )
                        .await
                        .map_err(failed)?;
                        executor.with_network_route(route)
                    } else {
                        executor
                    };
                    #[cfg(target_os = "linux")]
                    let executor = executor.with_network_helper(owner.helper.clone());
                    #[cfg(windows)]
                    let executor = executor.with_backend(Arc::new(
                        maka_host_runtime::sandbox::windows::Backend::new(
                            owner.store.owned_root().map_err(failed)?.canonical_path(),
                            &owner.helper,
                        ),
                    ));
                    (Ok(executor), true)
                }
                Err(error) => (Err(error.to_string()), false),
            };
            let mut definition = owner
                .tools
                .definition(SHELL_NAME)
                .ok_or_else(|| failed("Tool 'Shell' definition is unavailable"))?
                .clone();
            definition.input_schema = crate::tools::shell::apply_policy(
                definition.input_schema,
                &shell_policy,
                available,
            );
            push_tool_metadata(&mut names, &mut metadata, &definition);
            Some(executor)
        } else {
            None
        };

        let web_fetch = if let Some(web_tool) =
            service_preapproved(WEB_FETCH_NAME, AutomationOperation::WebFetch)
        {
            let capture = web_capture(owner, web_tool.target(), cancellation).await?;
            capture.available.then(|| WebFetchBinding {
                target: web_tool.target().clone(),
                basis: capture.basis,
            })
        } else {
            None
        };
        if web_fetch.is_some() {
            register_owner_tool(owner, WEB_FETCH_NAME, &mut names, &mut metadata)?;
        }

        let allow_session_list =
            service_preapproved(SESSION_LIST_NAME, AutomationOperation::SessionList).is_some();
        if allow_session_list {
            register_owner_tool(owner, SESSION_LIST_NAME, &mut names, &mut metadata)?;
        }

        let allow_session_read =
            service_preapproved(SESSION_READ_NAME, AutomationOperation::SessionRead).is_some();
        if allow_session_read {
            register_owner_tool(owner, SESSION_READ_NAME, &mut names, &mut metadata)?;
        }

        let allow_recall = owner.recall.enabled && builtin_allowed(RECALL_NAME);
        if allow_recall {
            register_owner_tool(owner, RECALL_NAME, &mut names, &mut metadata)?;
        }

        let allow_recall_more = owner.recall.enabled && builtin_allowed(RECALL_MORE_NAME);
        if allow_recall_more {
            register_owner_tool(owner, RECALL_MORE_NAME, &mut names, &mut metadata)?;
        }

        let mut mcp = BTreeMap::new();
        let mut mcp_tools = None;
        let may_use_mcp = admitted
            .as_deref()
            .is_none_or(|list| list.iter().any(|name| name.starts_with("mcp__")));
        if may_use_mcp
            && crate::mcp::floor_allows_mcp(&sandbox)
            && matches!(
                config.permissions.access,
                WorkspaceAccess::WorkspaceWrite | WorkspaceAccess::DangerFullAccess
            )
        {
            let fetched = tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err(failed("Script check cancelled")),
                result = owner.mcp_projects.available(&config.workspace, &sandbox) => result,
            };
            if let Ok(base_catalog) = fetched
                && let Ok(effective) = owner.mcp_projects.with_client(session_id, base_catalog)
            {
                for binding in effective.effective_background_bindings() {
                    let name = binding.name();
                    if binding.available()
                        && in_admitted(name)
                        && crate::mcp::permitted(config, name)
                        && let Some(definition) = effective.tools.definition(name)
                    {
                        push_tool_metadata(&mut names, &mut metadata, definition);
                        mcp.insert(name.to_owned(), binding);
                    }
                }
                if !mcp.is_empty() {
                    mcp_tools = Some(effective.tools.clone());
                }
            }
        }

        Ok((
            Arc::new(Self {
                owner: owner.clone(),
                session_id: session_id.to_owned(),
                cwd: path,
                sandbox,
                read,
                mutation,
                shell,
                shell_titles,
                allow_write,
                allow_edit,
                allow_apply_patch,
                web_fetch,
                allow_session_list,
                allow_session_read,
                allow_recall,
                allow_recall_more,
                mcp,
                mcp_tools,
                names,
            }),
            metadata,
        ))
    }

    fn invoke_read(
        executor: ReadExecutor,
        input: Value,
        cancellation: CancellationToken,
    ) -> ToolFuture {
        Box::pin(async move {
            let result = async {
                let input: maka_agent_facts::read::ReadInput =
                    serde_json::from_value(input).map_err(failed)?;
                let request = input.resolve().map_err(failed)?;
                match executor
                    .read(request, cell_read_page_budget(), cancellation)
                    .await?
                {
                    ReadOutput::Text(page) => serde_json::to_value(page).map_err(failed),
                    ReadOutput::Image { .. } => Err(failed(
                        "Read image requires a durable journal snapshot; use the Host typed Read path",
                    )),
                }
            }
            .await;
            encode_file_result(result)
        })
    }

    fn invoke_shell(
        executor: Result<ShellExecutor, String>,
        cwd: PathBuf,
        mut input: Value,
        cancellation: CancellationToken,
    ) -> ToolFuture {
        Box::pin(async move {
            let executor = match executor {
                Ok(executor) => executor,
                Err(message) => return encode_process_error(message),
            };
            if let Some(fields) = input.as_object_mut() {
                fields.remove("title");
            }
            let input = match ShellExecute::parse(input) {
                Ok(input) => input,
                Err(error) => return encode_process_error(error.to_string()),
            };
            if input.run_in_background || input.pty {
                return encode_process_error(
                    "Background processes and PTYs are unavailable in automation scripts",
                );
            }
            if input.additional_permissions.is_some() {
                return encode_process_error(
                    "Interactive permission escalation is unavailable in automation scripts",
                );
            }
            let timeout_ms = input
                .timeout_ms
                .map_or(MAX_SHELL_TIMEOUT_MS, |ms| ms.min(MAX_SHELL_TIMEOUT_MS));
            let executor = executor.with_login_shell(input.login);
            let command = input.command.clone();
            let plan =
                match tokio::task::spawn_blocking(move || executor.command_pipes(&command)).await {
                    Ok(Ok(plan)) => plan,
                    Ok(Err(error)) => return encode_process_error(error.to_string()),
                    Err(error) => return Err(failed(error)),
                };
            match plan.run_shell(Some(timeout_ms), cancellation).await {
                Ok(captured) => {
                    let value = captured.into_output(cwd, input.command);
                    serde_json::to_value(ProcessResult::Completed { value }).map_err(failed)
                }
                Err(
                    error @ (ToolError::OutcomeUnknown(_)
                    | ToolError::CleanupUnconfirmed(_)
                    | ToolError::Persistence(_)),
                ) => Err(error),
                Err(error) => encode_process_error(error.to_string()),
            }
        })
    }

    fn invoke_web_fetch(
        owner: Arc<Owner>,
        sandbox: Sandbox,
        web: WebFetchBinding,
        input: Value,
        cancellation: CancellationToken,
    ) -> ToolFuture {
        Box::pin(async move {
            let input: maka_web_api::contract::Fetch =
                serde_json::from_value(input).map_err(failed)?;
            let request = Arc::new(
                owner
                    .services
                    .select_method(&web.target, "capture")
                    .map_err(failed)?
                    .request(Identity::Native, cancellation)
                    .map_err(failed)?
                    .with_sandbox_floor(&sandbox)
                    .map_err(failed)?,
            );
            let scope = request.scope().clone();
            let authority = Arc::new(AutomationHttpAuthority {
                owner: owner.clone(),
                sandbox,
                web,
                request: request.clone(),
            });
            let client = Arc::new(Http::new(authority));
            let fetched = maka_web::fetch::Fetcher::new(client)
                .fetch(&scope, &input.url)
                .await;
            request
                .finish()
                .await
                .map_err(ToolError::CleanupUnconfirmed)?;
            match fetched {
                Ok(page) => encode_web_result(Ok(serde_json::to_value(page).map_err(failed)?)),
                Err(maka_web::fetch::Error::Settlement(error)) => encode_web_result(Err(error)),
                Err(maka_web::fetch::Error::Http(HttpError::CleanupUnconfirmed)) => Err(
                    ToolError::CleanupUnconfirmed("WebFetch HTTP cleanup unconfirmed".into()),
                ),
                Err(error) => encode_web_result(Err(failed(error))),
            }
        })
    }

    fn validate_input(&self, name: &str, input: &Value) -> Result<(), ToolError> {
        if name == SHELL_NAME
            && !self.shell_titles
            && input
                .as_object()
                .is_some_and(|fields| fields.contains_key("title"))
        {
            return Err(failed(
                "arguments do not match the declared tool schema: unexpected property 'title'",
            ));
        }
        let result = if self.mcp.contains_key(name) {
            self.mcp_tools
                .as_ref()
                .ok_or_else(|| failed("MCP tool schema catalog is unavailable"))?
                .as_catalog()
                .validate(name, input)
        } else {
            self.owner.tools.as_catalog().validate(name, input)
        };
        result.map_err(|rejection| failed(rejection.to_string()))
    }
}

impl ToolExecutor for AutomationTools {
    fn names(&self) -> Vec<String> {
        self.names.clone()
    }

    fn invoke(&self, name: String, input: Value, cancellation: CancellationToken) -> ToolFuture {
        if cancellation.is_cancelled() {
            return Box::pin(async { Err(failed("Tool call cancelled")) });
        }
        let validate = || self.validate_input(&name, &input);
        match name.as_str() {
            READ_NAME => {
                let Some(executor) = self.read.clone() else {
                    return Box::pin(async { Err(failed("Read is not allowed in this session")) });
                };
                if let Err(error) = validate() {
                    return Box::pin(async move { Err(error) });
                }
                Self::invoke_read(executor, input, cancellation)
            }
            WRITE_NAME => {
                if !self.allow_write {
                    return Box::pin(async { Err(failed("Write is not allowed in this session")) });
                }
                let Some(executor) = self.mutation.clone() else {
                    return Box::pin(async { Err(failed("Write is not allowed in this session")) });
                };
                if let Err(error) = validate() {
                    return Box::pin(async move { Err(error) });
                }
                Box::pin(async move {
                    encode_file_result(executor.invoke(name, input, cancellation).await)
                })
            }
            EDIT_NAME => {
                if !self.allow_edit {
                    return Box::pin(async { Err(failed("Edit is not allowed in this session")) });
                }
                let Some(executor) = self.mutation.clone() else {
                    return Box::pin(async { Err(failed("Edit is not allowed in this session")) });
                };
                if let Err(error) = validate() {
                    return Box::pin(async move { Err(error) });
                }
                Box::pin(async move {
                    encode_file_result(executor.invoke(name, input, cancellation).await)
                })
            }
            APPLY_PATCH_NAME => {
                if !self.allow_apply_patch {
                    return Box::pin(async {
                        Err(failed("ApplyPatch is not allowed in this session"))
                    });
                }
                let Some(executor) = self.mutation.clone() else {
                    return Box::pin(async {
                        Err(failed("ApplyPatch is not allowed in this session"))
                    });
                };
                if let Err(error) = validate() {
                    return Box::pin(async move { Err(error) });
                }
                Box::pin(async move {
                    encode_file_result(
                        executor
                            .invoke(PATCH_NAME.into(), input, cancellation)
                            .await,
                    )
                })
            }
            SHELL_NAME => {
                let Some(executor) = self.shell.clone() else {
                    return Box::pin(async { Err(failed("Shell is not allowed in this session")) });
                };
                if let Err(error) = validate() {
                    return Box::pin(async move { Err(error) });
                }
                Self::invoke_shell(executor, self.cwd.clone(), input, cancellation)
            }
            WEB_FETCH_NAME => {
                let Some(web) = self.web_fetch.clone() else {
                    return Box::pin(async {
                        Err(failed("WebFetch is not allowed in this session"))
                    });
                };
                if let Err(error) = validate() {
                    return Box::pin(async move { Err(error) });
                }
                Self::invoke_web_fetch(
                    self.owner.clone(),
                    self.sandbox.clone(),
                    web,
                    input,
                    cancellation,
                )
            }
            SESSION_LIST_NAME => {
                if !self.allow_session_list {
                    return Box::pin(async {
                        Err(failed("SessionList is not allowed in this session"))
                    });
                }
                if let Err(error) = validate() {
                    return Box::pin(async move { Err(error) });
                }
                let owner = self.owner.clone();
                let session_id = self.session_id.clone();
                Box::pin(async move {
                    let mut input: SessionListInput =
                        serde_json::from_value(input).map_err(failed)?;
                    if matches!(input.scope, SessionToolScope::Children)
                        && input.parent_session_id.is_none()
                    {
                        input.parent_session_id = Some(session_id);
                    }
                    let request = owner
                        .services
                        .request(Identity::Native, cancellation)
                        .map_err(failed)?;
                    let result = owner.session_list_tool(input, request.scope()).await;
                    request
                        .finish()
                        .await
                        .map_err(ToolError::CleanupUnconfirmed)?;
                    serde_json::to_value(result.map_err(failed)?).map_err(failed)
                })
            }
            SESSION_READ_NAME => {
                if !self.allow_session_read {
                    return Box::pin(async {
                        Err(failed("SessionRead is not allowed in this session"))
                    });
                }
                if let Err(error) = validate() {
                    return Box::pin(async move { Err(error) });
                }
                let owner = self.owner.clone();
                let session_id = self.session_id.clone();
                Box::pin(async move {
                    let mut input: SessionReadInput =
                        serde_json::from_value(input).map_err(failed)?;
                    if input.session_id.is_none() {
                        input.session_id = Some(session_id);
                    }
                    let request = owner
                        .services
                        .request(Identity::Native, cancellation)
                        .map_err(failed)?;
                    let result = owner.session_read_tool(input, request.scope()).await;
                    request
                        .finish()
                        .await
                        .map_err(ToolError::CleanupUnconfirmed)?;
                    serde_json::to_value(result.map_err(failed)?).map_err(failed)
                })
            }
            RECALL_NAME => {
                if !self.allow_recall {
                    return Box::pin(async {
                        Err(failed("Recall is not allowed in this session"))
                    });
                }
                if let Err(error) = validate() {
                    return Box::pin(async move { Err(error) });
                }
                let recall = self.owner.recall.clone();
                let session_id = self.session_id.clone();
                Box::pin(async move {
                    recall
                        .invoke_background(&session_id, RECALL_NAME, input, cancellation)
                        .await
                })
            }
            RECALL_MORE_NAME => {
                if !self.allow_recall_more {
                    return Box::pin(async {
                        Err(failed("RecallMore is not allowed in this session"))
                    });
                }
                if let Err(error) = validate() {
                    return Box::pin(async move { Err(error) });
                }
                let recall = self.owner.recall.clone();
                let session_id = self.session_id.clone();
                Box::pin(async move {
                    recall
                        .invoke_background(&session_id, RECALL_MORE_NAME, input, cancellation)
                        .await
                })
            }
            _ => {
                if let Some(binding) = self.mcp.get(&name).cloned() {
                    if let Err(error) = validate() {
                        return Box::pin(async move { Err(error) });
                    }
                    return binding.invoke_background(input, cancellation);
                }
                Box::pin(async move {
                    Err(failed(format!(
                        "Tool '{name}' is unavailable in automation scripts"
                    )))
                })
            }
        }
    }
}

fn register_owner_tool(
    owner: &Owner,
    name: &str,
    names: &mut Vec<String>,
    metadata: &mut Vec<ToolMetadata>,
) -> Result<(), ToolError> {
    let definition = owner
        .tools
        .definition(name)
        .ok_or_else(|| failed(format!("Tool '{name}' definition is unavailable")))?;
    push_tool_metadata(names, metadata, definition);
    Ok(())
}

fn push_tool_metadata(
    names: &mut Vec<String>,
    metadata: &mut Vec<ToolMetadata>,
    definition: &maka_agent_facts::tools::ToolDefinition,
) {
    names.push(definition.name.clone());
    metadata.push(ToolMetadata {
        name: maka_js_runtime::tool_identifier(&definition.name),
        description: maka_tools::CodeCells::render_tool_declaration(
            definition,
            maka_agent_facts::execution::CodeLanguage::JavaScript,
        ),
    });
}

fn cell_read_page_budget() -> usize {
    let envelope = serde_json::to_string(&FileResult::Completed { value: Value::Null })
        .expect("file result envelope")
        .len()
        - "null".len();
    maka_agent_facts::read::CELL_READ_PAGE_CHARS - envelope
}

fn encode_web_result(result: Result<Value, ToolError>) -> Result<Value, ToolError> {
    match result {
        Ok(value) => serde_json::to_value(maka_web_api::contract::ResultValue::Completed { value })
            .map_err(failed),
        Err(
            error @ (ToolError::OutcomeUnknown(_)
            | ToolError::CleanupUnconfirmed(_)
            | ToolError::Persistence(_)),
        ) => Err(error),
        Err(ToolError::Failed(message) | ToolError::Io { message, .. }) => {
            serde_json::to_value(maka_web_api::contract::ResultValue::Failed { message })
                .map_err(failed)
        }
        Err(error) => Err(error),
    }
}

fn encode_file_result(result: Result<Value, ToolError>) -> Result<Value, ToolError> {
    match result {
        Ok(value) => serde_json::to_value(FileResult::Completed { value }).map_err(failed),
        Err(
            error @ (ToolError::OutcomeUnknown(_)
            | ToolError::CleanupUnconfirmed(_)
            | ToolError::Persistence(_)),
        ) => Err(error),
        Err(ToolError::Failed(message) | ToolError::Io { message, .. }) => {
            serde_json::to_value(FileResult::Failed { message }).map_err(failed)
        }
        Err(error) => Err(error),
    }
}

fn encode_process_error(message: impl Into<String>) -> Result<Value, ToolError> {
    serde_json::to_value(ProcessResult::Failed {
        message: message.into(),
    })
    .map_err(failed)
}

fn select_shell(
    executor: ShellExecutor,
    shell: &maka_agent_facts::configuration::policy::ShellPolicy,
) -> Result<ShellExecutor, ToolError> {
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

fn sandbox_allows_destination(sandbox: &Sandbox, destination: &Destination) -> bool {
    match sandbox {
        Sandbox::Disabled => true,
        Sandbox::Managed { network, .. } | Sandbox::External { network } => {
            network.allows(destination)
        }
    }
}

struct AutomationHttpAuthority {
    owner: Arc<Owner>,
    sandbox: Sandbox,
    web: WebFetchBinding,
    request: Arc<maka_host_runtime::application::NativeRequest>,
}

impl Authority for AutomationHttpAuthority {
    fn admit(&self, call: &Scope) -> Result<Box<dyn std::marker::Send>, HttpError> {
        if call.cancellation.is_cancelled() || self.owner.stop.is_cancelled() {
            return Err(HttpError::Denied);
        }
        Ok(Box::new(()))
    }

    fn policy<'a>(
        &'a self,
        call: &'a Scope,
        destination: &'a Destination,
        _origin: String,
    ) -> BoxFuture<'a, Result<maka_network::Policy, HttpError>> {
        Box::pin(async move {
            self.check(call, destination).await?;
            let network = self
                .owner
                .configuration
                .network_configuration()
                .await
                .map_err(|error| HttpError::Failed(error.to_string()))?;
            maka_network::Policy::from_host_settings(&network.proxy, network.password.as_deref())
                .await
                .map_err(|error| HttpError::Failed(error.to_string()))
        })
    }

    fn check<'a>(
        &'a self,
        call: &'a Scope,
        destination: &'a Destination,
    ) -> BoxFuture<'a, Result<(), HttpError>> {
        Box::pin(async move {
            if call.cancellation.is_cancelled() || self.owner.stop.is_cancelled() {
                return Err(HttpError::Denied);
            }
            let effective = self
                .sandbox
                .intersect(call.sandbox_floor())
                .map_err(|_| HttpError::Denied)?;
            if !sandbox_allows_destination(&effective, destination) {
                return Err(HttpError::Denied);
            }
            let capture = web_capture_on_request(&self.request, &self.web.target)
                .await
                .map_err(|error| HttpError::Failed(error.to_string()))?;
            if !capture.available || capture.basis.revision != self.web.basis.revision {
                return Err(HttpError::Denied);
            }
            Ok(())
        })
    }

    fn record(
        &self,
        _call: Scope,
        _operation: maka_event_log::effects::Operation,
        _destination: Destination,
        effect: BoxFuture<'static, Result<Value, ToolError>>,
    ) -> BoxFuture<'static, Result<Value, ToolError>> {
        effect
    }

    fn spawn(&self, worker: Worker) -> Result<(), HttpError> {
        let cancel = self.owner.stop.child_token();
        self.owner.workers.spawn(async move {
            let _ = worker(cancel).await;
        });
        Ok(())
    }
}

async fn web_capture_on_request(
    request: &maka_host_runtime::application::NativeRequest,
    target: &maka_host_runtime::application::ServiceTarget,
) -> Result<maka_web_api::contract::Capture, ToolError> {
    let value = request
        .call_target(
            target,
            "capture".into(),
            serde_json::json!({}),
            Attachments::default(),
        )
        .map_err(failed)?
        .await
        .map_err(failed)?;
    serde_json::from_value::<maka_web_api::contract::Capture>(value).map_err(failed)
}

async fn web_capture(
    owner: &Arc<Owner>,
    target: &maka_host_runtime::application::ServiceTarget,
    cancellation: &CancellationToken,
) -> Result<maka_web_api::contract::Capture, ToolError> {
    let services = owner
        .services
        .select_method(target, "capture")
        .map_err(failed)?;
    let request = services
        .request(Identity::Native, cancellation.child_token())
        .map_err(failed)?;
    let captured = web_capture_on_request(&request, target).await;
    request
        .finish()
        .await
        .map_err(ToolError::CleanupUnconfirmed)?;
    captured
}

fn failed(error: impl std::fmt::Display) -> ToolError {
    ToolError::Failed(error.to_string())
}
