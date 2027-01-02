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
use crate::contract::{ToolConfirmation, ToolInput};
use crate::owner::{
    discovery, image_generation, mcp::tools as mcp_tools, quick_tools_tools, settings_tools,
    tool_providers,
};
use crate::tools::Service;
use maka_agent_authority::computer::NativeCallAccess;
use maka_agent_facts::{
    cells::CellId,
    durable::ExecutionIdentity,
    tool_call::ToolCallIdentity,
    tools::{ToolCallContext, ToolError, ToolExecutor, ToolFuture},
};
use maka_capabilities::call::{Attachments, Identity};
use maka_code_runtime::ToolMetadata;
use maka_plugin_core::work::WorkCustody;
use maka_sandbox::Sandbox;
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod access;
use access::Call;

pub(super) struct AutomationTools {
    owner: Arc<Owner>,
    execution: ExecutionIdentity,
    custody: Arc<dyn WorkCustody>,
    sandbox: Sandbox,
    config: ResolvedConfiguration,
    cell: CellId,
    cancellation: CancellationToken,
    catalog: maka_tools::ToolCatalog,
    services: BTreeMap<String, Service<()>>,
    providers: Arc<tool_providers::Snapshot>,
    mcp: BTreeMap<String, crate::mcp::LiveBinding>,
    effective: Arc<crate::mcp::Catalog>,
    names: Arc<[String]>,
}

impl AutomationTools {
    pub(super) async fn build(
        owner: &Arc<Owner>,
        store: maka_event_log::SessionStore,
        config: ResolvedConfiguration,
        ceiling: &Sandbox,
        cancellation: &CancellationToken,
    ) -> Result<(Arc<Self>, Vec<ToolMetadata>), ToolError> {
        let session_id = store.id();
        let sandbox = owner
            .capture_sandbox(&config, ceiling)
            .await
            .map_err(failed)?;
        if matches!(sandbox, Sandbox::External { .. }) {
            return Err(failed(
                "External sandbox delegation is unavailable for automation scripts",
            ));
        }
        let admitted = intersect_tools(
            config.tools.clone(),
            owner
                .store
                .checkpoint_execution()
                .and_then(|e| e.grant().permissions.tools.clone()),
        );
        let writable = config.permissions.access != WorkspaceAccess::ReadOnly;
        let plugins = writable && crate::mcp::floor_allows_mcp(&sandbox);
        let may_use_mcp = admitted.as_ref().is_none_or(|names| {
            names
                .iter()
                .any(|n| n.starts_with("mcp__") || n == mcp_tools::LIST)
        });
        let effective = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(failed("Script check cancelled")),
            result = async {
                if plugins && may_use_mcp {
                    let base = owner.mcp_projects.available(&config.workspace, &sandbox).await?;
                    owner.mcp_projects.with_client(session_id, base)
                } else {
                    Ok(owner.mcp_projects.base_ready().await)
                }
            } => result.map_err(failed)?,
        };
        let providers = owner.tool_providers.snapshot();
        let selected = owner.select_catalog_tools(
            &effective.tools,
            Some(session_id),
            admitted.as_deref(),
            None,
        );
        let nested = selected.as_catalog().nested();
        let mut excluded = vec![
            "ScheduledTask",
            baka::SEND_USER,
            baka::SHOW_ON_DESKTOP,
            baka::HIDE_FROM_DESKTOP,
            baka::MOVE_ON_DESKTOP,
            baka::DISMISS_CHOICE,
            baka::GROUP_WORK,
            baka::GET_RUNTIME_SNAPSHOT,
            "Desktop",
            "Browser",
            "CreateGoal",
            image_generation::NAME,
            settings_tools::UPDATE,
            quick_tools_tools::UPDATE,
            mcp_tools::INSTALL,
            mcp_tools::UPDATE,
            mcp_tools::UNINSTALL,
        ];
        if !owner.baka.is(session_id) {
            excluded.push(discovery::MEMORY);
        }
        let mcp: BTreeMap<_, _> = effective
            .effective_background_bindings()
            .into_iter()
            .filter(|binding| {
                plugins
                    && binding.available()
                    && nested.contains(binding.name())
                    && crate::mcp::permitted(&config, binding.name())
            })
            .map(|binding| (binding.name().to_owned(), binding))
            .collect();
        for definition in nested.definitions() {
            let name = definition.name.as_str();
            if name.starts_with("mcp__") {
                if !mcp.contains_key(name) {
                    excluded.push(name);
                }
                continue;
            }
            if !owner.tools.contains(name)
                && (!plugins
                    || !providers.bindings.contains_key(name)
                    || !crate::mcp::permitted(&config, name)
                    || providers.internal_bindings.get(name) != effective.bindings.get(name))
            {
                excluded.push(name);
            }
        }

        let cell = CellId::new();
        let execution = ExecutionIdentity::automation(session_id.into(), cell);
        let custody = store.work_custody().map_err(failed)?;
        let mut services = BTreeMap::new();
        let mut web = BTreeMap::new();
        let mut shell = None;
        for (selected, mut service) in owner.tool_catalog.services(&nested) {
            let name = selected.name();
            let selection = service.selection();
            if selection.confirmation != ToolConfirmation::Preapproved
                || selected.requires_turn
                || (!writable && service.writes_files())
            {
                excluded.push(name);
                continue;
            }
            if service.is_shell() {
                let policy = owner
                    .configuration
                    .runtime_policy()
                    .await
                    .map_err(failed)?
                    .policy
                    .shell;
                service.bind_shell(policy.clone());
                shell = Some(policy);
            }
            if service.selection().input == ToolInput::Web {
                let target = &service.selection().target;
                if !web.contains_key(target) {
                    let request = owner
                        .services
                        .select_method(target, "capture")
                        .map_err(failed)?
                        .request_with_work(
                            Identity::Agent {
                                execution: execution.clone(),
                                operation_id: None,
                            },
                            cancellation.child_token(),
                            custody.clone(),
                        )
                        .map_err(failed)?
                        .with_sandbox_floor(&sandbox)
                        .map_err(failed)?;
                    let result = async {
                        request
                            .call_target(
                                target,
                                "capture".into(),
                                serde_json::json!({}),
                                Attachments::default(),
                            )?
                            .await
                    }
                    .await;
                    request
                        .finish()
                        .await
                        .map_err(ToolError::CleanupUnconfirmed)?;
                    let capture: maka_web_api::contract::Capture =
                        serde_json::from_value(result.map_err(failed)?).map_err(failed)?;
                    web.insert(target.clone(), capture);
                }
                let capture = &web[target];
                if !capture.available
                    || (service.selection().method == "search"
                        && !matches!(
                            maka_web::search::select(capture, None),
                            Some(maka_web::search::Selection::Custom)
                        ))
                {
                    excluded.push(name);
                    continue;
                }
                service.bind_web(capture.basis.clone());
            }
            services.insert(name.to_owned(), service);
        }
        let catalog = nested.excluding(&excluded);
        let names = catalog.names().into();
        let metadata = catalog
            .definitions()
            .map(|definition| {
                let mut adjusted;
                let definition = if let Some(policy) = &shell
                    && services
                        .get(&definition.name)
                        .is_some_and(Service::is_shell)
                {
                    adjusted = definition.clone();
                    adjusted.input_schema =
                        crate::tools::shell::apply_policy(adjusted.input_schema, policy, true);
                    &adjusted
                } else {
                    definition
                };
                ToolMetadata {
                    name: maka_js_runtime::tool_identifier(&definition.name),
                    description: maka_tools::CodeCells::render_tool_declaration(
                        definition,
                        maka_agent_facts::execution::CodeLanguage::JavaScript,
                    ),
                }
            })
            .collect();
        Ok((
            Arc::new(Self {
                owner: owner.clone(),
                execution,
                custody,
                sandbox,
                config,
                cell,
                cancellation: cancellation.clone(),
                catalog,
                services,
                providers,
                mcp,
                effective,
                names,
            }),
            metadata,
        ))
    }
}

impl ToolExecutor for AutomationTools {
    fn names(&self) -> Vec<String> {
        self.names.to_vec()
    }
    fn invoke(&self, name: String, input: Value, cancellation: CancellationToken) -> ToolFuture {
        if cancellation.is_cancelled() {
            return Box::pin(async { Err(failed("Tool call cancelled")) });
        }
        if let Err(e) = self.catalog.validate(&name, &input) {
            return Box::pin(async move { Err(failed(e)) });
        }
        if let Some(binding) = self.mcp.get(&name) {
            return binding.invoke_background(input, cancellation);
        }
        let operation = Uuid::new_v4();
        let operation_id = format!("cell:{}:{operation}", self.cell);
        let context = ToolCallContext {
            execution: self.execution.clone(),
            call: ToolCallIdentity::standalone(operation_id.clone()),
            operation_id,
            custody: Some(self.custody.clone()),
        };
        let owner = self.owner.clone();
        if let Some(service) = self.services.get(&name).cloned() {
            let names = self.names.clone();
            let access = Arc::new(Call::new(self, context, operation));
            return Box::pin(
                async move { service.invoke(input, names, access, cancellation).await },
            );
        }
        if self.providers.bindings.contains_key(&name) && !self.owner.tools.contains(&name) {
            let providers = self.providers.clone();
            let access = Call::new(self, context, operation);
            return Box::pin(async move {
                let frozen = &providers.bindings[&name];
                let input = frozen.input_projection.decode(input).map_err(failed)?;
                let live = access.current().await?;
                if !crate::mcp::permitted(&live, &name) {
                    return Err(failed("plugin tool permissions changed before dispatch"));
                }
                owner
                    .tool_providers
                    .invoke(
                        frozen,
                        input,
                        access.call,
                        live.workspace.path,
                        &access.floor,
                        cancellation,
                    )
                    .await?
                    .into_code_value()
                    .map_err(failed)
            });
        }
        if name == settings_tools::GET {
            return Box::pin(async move {
                settings_tools::execute_get(
                    owner,
                    settings_tools::ReadOnlyScope::Restricted,
                    cancellation,
                )
                .await?
                .into_code_value()
                .map_err(failed)
            });
        }
        if name == quick_tools_tools::GET {
            return Box::pin(async move {
                quick_tools_tools::execute_get(
                    owner,
                    quick_tools_tools::parse_get(input).map_err(failed)?,
                    cancellation,
                )
                .await?
                .into_code_value()
                .map_err(failed)
            });
        }
        if name == mcp_tools::LIST {
            let catalog = self.effective.clone();
            let config = self.config.clone();
            let floor = self.sandbox.clone();
            return Box::pin(async move {
                mcp_tools::list(&owner, &config, &floor, &catalog)
                    .await?
                    .into_code_value()
                    .map_err(failed)
            });
        }
        let prepare = self
            .catalog
            .prepare(name, input, context, cancellation.clone());
        Box::pin(async move {
            let effect = prepare.await.map_err(failed)?;
            effect
                .execute_background(cancellation)
                .await?
                .into_code_value()
                .map_err(failed)
        })
    }
}

fn failed(error: impl std::fmt::Display) -> ToolError {
    ToolError::Failed(error.to_string())
}
