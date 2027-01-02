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

//! Explicit service-to-tool projection. Imports describe bindings, not grants.

pub(crate) mod computer;
pub(crate) mod image;
pub(crate) mod shell;
pub(crate) mod title;
mod web;
use crate::contract::{ServiceTool, ToolConfirmation, ToolInput, ToolResult};
use crate::owner::access::RunAccess;
use futures_util::FutureExt;
use maka_agent_facts::execution::EditingTools;
use maka_agent_facts::language::Language;
use maka_agent_facts::tool_call::ToolRejection;
use maka_agent_facts::tool_output::ToolOutput;
use maka_agent_facts::tool_output::ToolSuccess;
use maka_agent_facts::tools::PreparationFuture;
use maka_agent_facts::tools::PreparedEffect;
use maka_agent_facts::tools::ToolCallContext;
use maka_agent_facts::tools::ToolDefinition;
use maka_agent_facts::tools::ToolError;
use maka_agent_facts::tools::ToolHandler;
use maka_agent_facts::tools::ToolNesting;
use maka_agent_facts::tools::ToolPreparer;
use maka_agent_facts::tools::ToolRegistration;
use maka_agent_facts::tools::ToolSemantics;
use maka_capabilities::call::Attachments;
use maka_capabilities::call::Identity;
use maka_host_runtime::application::{NativeServices, ServiceTarget};

pub(crate) use maka_agent_facts::tool_call::operation_uuid;
use maka_plugin_core::operation::OperationResult;
use maka_plugin_core::{
    contract::{Interface, MethodMode},
    operation::{OperationOutcome, OperationReply, Receipt},
};
use maka_tool_catalog::input::Projection;
use maka_tools::ToolCatalog;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{panic::AssertUnwindSafe, sync::Arc};
use tokio_util::sync::CancellationToken;
#[cfg(test)]
use uuid::Uuid;

#[derive(Clone, PartialEq)]
pub(crate) struct SelectedTool {
    pub(crate) baka_memory_tool: bool,
    pub(crate) notes_search_tool: bool,
    pub(crate) requires_turn: bool,
    selection: ServiceTool,
    binding: String,
    pub(crate) discovery_group: crate::contract::DiscoveryToolGroup,
}

/// The tool selected by the Agent's configuration, resolved through its current
/// authorized service slot. An admitted operation captures its own binding.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ServiceSelection {
    selection: ServiceTool,
}

/// Frozen declarations and binding evidence. These bytes are never live tool authority.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SelectionSnapshot {
    pub definitions: Vec<ToolDefinition>,
    pub direct_only: std::collections::BTreeSet<String>,
    pub services: Vec<ServiceSelection>,
    pub internal_bindings: std::collections::BTreeMap<String, Option<String>>,
}

impl SelectedTool {
    pub(crate) fn name(&self) -> &str {
        &self.selection.name
    }
    pub(crate) fn reads_session_content(&self) -> bool {
        use crate::contract::DiscoveryToolGroup;
        self.discovery_group == DiscoveryToolGroup::ReadFiles
            || (self.discovery_group == DiscoveryToolGroup::History
                && self.selection.method == "sessionRead")
    }
    pub(crate) fn permits_approval(&self, name: &str, method: &str, binding: &str) -> bool {
        self.selection.name == name
            && self.selection.method == method
            && self.binding == binding
            && self.selection.confirmation == ToolConfirmation::Preapproved
    }
    pub(crate) fn declaration(&self) -> ServiceSelection {
        ServiceSelection {
            selection: self.selection.clone(),
        }
    }
    fn services(&self, services: &NativeServices) -> Result<NativeServices, String> {
        if services.binding(&self.selection.target)?.execution_basis() != self.binding {
            return Err("original native tool binding changed".into());
        }
        services.select_method(&self.selection.target, &self.selection.method)
    }
    pub(crate) async fn query_json(
        &self,
        services: &NativeServices,
        stop: CancellationToken,
        payload: Value,
    ) -> Result<Value, String> {
        let services = self.services(services)?;
        let request = services.request(Identity::Native, stop)?;
        let result = request
            .call_target(
                &self.selection.target,
                self.selection.method.clone(),
                payload,
                Attachments::default(),
            )?
            .await;
        let cleanup = request.finish().await;
        let value = result?;
        cleanup?;
        Ok(value)
    }
}

impl ServiceSelection {
    pub(crate) fn name(&self) -> &str {
        &self.selection.name
    }
    fn matches(&self, live: &SelectedTool) -> bool {
        let admitted = &self.selection;
        let current = &live.selection;
        admitted.name == current.name
            && admitted.target == current.target
            && admitted.method == current.method
            && admitted.input == current.input
            && admitted.result == current.result
            && admitted.confirmation == current.confirmation
            && admitted.nestable == current.nestable
    }
}

fn is_mcp_binding(binding: &Option<String>) -> bool {
    binding.as_deref().is_none_or(|id| id.starts_with("mcp:"))
}

fn is_tool_provider_binding(binding: &Option<String>) -> bool {
    binding
        .as_deref()
        .is_some_and(|id| id.starts_with("tool_provider:"))
}

impl SelectionSnapshot {
    pub(crate) fn rebind_for_unadmitted(
        &self,
        live_tools: &Declarations,
        live_services: &[SelectedTool],
        live_bindings: &std::collections::BTreeMap<String, Option<String>>,
        uses_host_services: bool,
        excluded_host_tools: &[&str],
    ) -> Self {
        let live_by_name: std::collections::BTreeMap<&str, &ToolDefinition> = live_tools
            .definitions()
            .map(|definition| (definition.name.as_str(), definition))
            .collect();
        let live_direct_only: std::collections::BTreeSet<String> =
            live_tools.direct_only_names().into_iter().collect();
        let preserve_unloaded_provider = |name: &str, binding: &Option<String>| {
            is_tool_provider_binding(binding) && !live_bindings.contains_key(name)
        };

        let mut definitions = Vec::new();
        let mut direct_only = std::collections::BTreeSet::new();
        for original_def in &self.definitions {
            let name = original_def.name.as_str();
            if uses_host_services
                && self.internal_bindings.get(name).is_some_and(|binding| {
                    is_mcp_binding(binding) || preserve_unloaded_provider(name, binding)
                })
            {
                definitions.push(original_def.clone());
                if self.direct_only.contains(name) {
                    direct_only.insert(original_def.name.clone());
                }
                continue;
            }
            let Some(live_def) = live_by_name.get(name) else {
                continue;
            };
            if original_def.provider != live_def.provider {
                continue;
            }
            let is_direct_only = live_direct_only.contains(name);
            if is_direct_only != self.direct_only.contains(name) {
                continue;
            }
            if uses_host_services && !self.matches_service(name, live_services) {
                continue;
            }
            if self.internal_bindings.get(name) != live_bindings.get(name) {
                continue;
            }
            definitions.push((*live_def).clone());
            if is_direct_only {
                direct_only.insert(original_def.name.clone());
            }
        }

        let services = if uses_host_services {
            self.services
                .iter()
                .filter_map(|original| {
                    live_services
                        .iter()
                        .find(|tool| {
                            !excluded_host_tools.contains(&tool.name()) && original.matches(tool)
                        })
                        .map(SelectedTool::declaration)
                })
                .collect()
        } else {
            Vec::new()
        };

        let internal_bindings = if uses_host_services {
            self.internal_bindings
                .iter()
                .filter(|(name, binding)| {
                    is_mcp_binding(binding)
                        || preserve_unloaded_provider(name.as_str(), binding)
                        || live_bindings.get(name.as_str()) == Some(*binding)
                })
                .map(|(name, binding)| (name.clone(), binding.clone()))
                .collect()
        } else {
            std::collections::BTreeMap::new()
        };

        Self {
            definitions,
            direct_only,
            services,
            internal_bindings,
        }
    }

    pub(crate) fn matches_service(&self, name: &str, actual: &[SelectedTool]) -> bool {
        let original = self.services.iter().find(|tool| tool.name() == name);
        let current = actual.iter().find(|tool| tool.name() == name);
        match (original, current) {
            (Some(original), Some(current)) => original.matches(current),
            (None, None) => true,
            _ => false,
        }
    }

    pub(crate) fn selected_service(
        &self,
        services: &NativeServices,
        actual: &[SelectedTool],
        name: &str,
    ) -> Result<Option<(SelectedTool, NativeServices)>, String> {
        let Some(original) = self
            .services
            .iter()
            .find(|selected| selected.name() == name)
        else {
            if actual.iter().any(|selected| selected.name() == name) {
                return Err("native tool is absent from the original Run selection".into());
            }
            return Ok(None);
        };
        let current = actual
            .iter()
            .find(|tool| original.matches(tool))
            .ok_or("original native tool declaration changed")?;
        Ok(Some((current.clone(), current.services(services)?)))
    }
    pub(crate) fn validate_recovery_service(
        &self,
        services: &NativeServices,
        actual: &[SelectedTool],
        intent: &maka_event_log::applications::intents::CallerIntent,
        execution: &maka_agent_facts::durable::ExecutionIdentity,
        operation_id: &str,
        selected: &(SelectedTool, NativeServices),
    ) -> Result<(), String> {
        let descriptor: NativeToolRecovery = serde_json::from_value(intent.recovery.clone())
            .map_err(|error| format!("original native tool descriptor is unavailable: {error}"))?;
        if descriptor.kind != "agent_native_tool"
            || descriptor.version != 1
            || descriptor.correlation.execution != *execution
            || descriptor.correlation.operation_id != operation_id
            || operation_uuid(execution, &descriptor.correlation.operation_id)
                != intent.reference.operation
            || descriptor.correlation.tool_use_id
                != maka_agent_facts::tool_call::tool_use_id(
                    execution.run_id,
                    &descriptor.correlation.operation_id,
                )
            || descriptor.target != descriptor.selection.target
            || descriptor.method != descriptor.selection.method
        {
            return Err("original native tool descriptor differs from its caller intent".into());
        }
        let current = &selected.0;
        if !self
            .services
            .iter()
            .any(|original| original.matches(current))
            || !actual.contains(current)
        {
            return Err("original native tool selection or declaration changed".into());
        }
        if descriptor.selection != current.selection || descriptor.binding != current.binding {
            return Err("original native tool scope differs from its caller intent".into());
        }
        let binding = services.binding(&descriptor.selection.target)?;
        if binding.consumer().instance() != &intent.consumer
            || binding.provider().instance() != &intent.reference.namespace
            || binding.export() != intent.reference.export
            || descriptor.method != intent.reference.method
            || binding.execution_basis() != descriptor.binding
        {
            return Err("original native tool provider binding changed".into());
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeToolRecovery {
    kind: String,
    version: u32,
    correlation: NativeToolCorrelation,
    selection: ServiceTool,
    binding: String,
    target: ServiceTarget,
    method: String,
    input: Value,
    resources: Value,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NativeToolCorrelation {
    execution: maka_agent_facts::durable::ExecutionIdentity,
    operation_id: String,
    tool_use_id: String,
}

/// Validated tool metadata used by Session setup and Run admission.
#[derive(Clone)]
pub(crate) struct Declarations(ToolCatalog);

impl Declarations {
    pub fn names(&self) -> Vec<String> {
        self.0.names()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.0.contains(name)
    }

    pub fn definitions(&self) -> impl Iterator<Item = &ToolDefinition> {
        self.0.definitions()
    }

    pub fn direct_only_names(&self) -> Vec<String> {
        self.0.direct_only().names()
    }

    pub fn excluding(&self, names: &[&str]) -> Self {
        Self(self.0.excluding(names))
    }

    pub fn with_direct_only(&self, names: &[&str]) -> Self {
        Self(self.0.with_direct_only(names))
    }

    pub fn with_additional(
        self,
        declarations: impl IntoIterator<Item = ToolRegistration>,
    ) -> Result<Self, maka_tool_catalog::CatalogError> {
        self.0.with_additional(declarations).map(Self)
    }

    pub(crate) fn with_non_colliding_from(self, other: &Self) -> Self {
        Self(self.0.with_non_colliding_from(&other.0))
    }

    pub(crate) fn as_catalog(&self) -> &ToolCatalog {
        &self.0
    }

    pub(crate) fn from_catalog(catalog: ToolCatalog) -> Self {
        Self(catalog)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResultErrorContract {
    RpcOnly,
    Files,
    Processes,
    Web,
}

impl ResultErrorContract {
    fn for_contract(
        contract: &maka_plugin_core::contract::Contract,
        file_contract: &maka_plugin_core::contract::Contract,
        process_contract: &maka_plugin_core::contract::Contract,
        web_contract: &maka_plugin_core::contract::Contract,
    ) -> Self {
        if contract == file_contract {
            Self::Files
        } else if contract == process_contract {
            Self::Processes
        } else if contract == web_contract {
            Self::Web
        } else {
            Self::RpcOnly
        }
    }

    fn for_recovery_contract(
        contract: &maka_plugin_core::operation::RecoveryContract,
    ) -> Option<Self> {
        if contract.transport != maka_plugin_core::contract::Transport::Remote {
            return None;
        }
        match (contract.name.as_str(), contract.version) {
            (
                maka_workspace_api::files::CONTRACT_NAME,
                maka_workspace_api::files::CONTRACT_VERSION,
            ) => Some(Self::Files),
            (
                maka_workspace_api::processes::CONTRACT_NAME,
                maka_workspace_api::processes::CONTRACT_VERSION,
            ) => Some(Self::Processes),
            (maka_web_api::contract::CONTRACT_NAME, maka_web_api::contract::CONTRACT_VERSION) => {
                Some(Self::Web)
            }
            _ => None,
        }
    }

    fn is_error(self, method: &str, value: &Value) -> bool {
        match self {
            Self::RpcOnly => false,
            Self::Files => maka_workspace_api::files::FileResult::method_is_error(method, value),
            Self::Processes => {
                maka_workspace_api::processes::ProcessResult::method_is_error(method, value)
            }
            Self::Web => maka_web_api::contract::ResultValue::method_is_error(method, value),
        }
    }
}

pub(crate) fn recovered_operation(
    reply: &OperationReply,
) -> Option<(bool, maka_agent_facts::tool_output::OperationProjection)> {
    let Receipt::Recorded {
        outcome:
            OperationOutcome::Returned {
                result: OperationResult::Success { value },
            },
        cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
    } = &reply.receipt
    else {
        return None;
    };
    if computer::is_call(reply) {
        return Some(computer::recovered(value));
    }
    let contract = ResultErrorContract::for_recovery_contract(&reply.reference.contract)?;
    Some((
        contract.is_error(&reply.reference.method, value),
        maka_agent_facts::tool_output::OperationProjection::Result,
    ))
}

struct PreparedServiceTool {
    selected: SelectedTool,
    services: NativeServices,
    target: String,
    is_agent: bool,
    computer: bool,
    network_ceiling: bool,
    file_ceiling: bool,
    error_contract: ResultErrorContract,
    input_projection: Projection,
    title_kind: Option<title::Kind>,
    presentation: Option<String>,
    mode: MethodMode,
    shell_input: Option<Arc<Value>>,
}

/// Pre-validated, pre-compiled Host tool catalog reused across Runs without
/// re-inlining schemas or recompiling JSON Schema validators.
pub(crate) struct PreparedCatalog {
    run_base: ToolCatalog,
    dynamic_definitions: std::collections::BTreeSet<String>,
    resources_only_reads: ToolCatalog,
    services: Vec<PreparedServiceTool>,
    tool_names: ToolNames,
}

pub(crate) struct Catalog {
    pub tools: Declarations,
    pub prepared: PreparedCatalog,
    pub basis: Vec<SelectedTool>,
    /// Derived from actual bound contracts and methods, never display names.
    pub editing: Vec<(String, EditingTools)>,
}

impl PreparedServiceTool {
    fn bind<A>(&self, access: A, tool_names: ToolNames) -> Service<A> {
        Service {
            services: self.services.clone(),
            access,
            binding: self.selected.binding.clone(),
            target: self.target.clone(),
            tool_names,
            selection: self.selected.selection.clone(),
            is_agent: self.is_agent,
            computer: self.computer,
            network_ceiling: self.network_ceiling,
            file_ceiling: self.file_ceiling,
            error_contract: self.error_contract,
            input_projection: self.input_projection,
            title_kind: self.title_kind,
            presentation: self.presentation.clone(),
            mode: self.mode,
            web_basis: None,
            shell: None,
        }
    }
}

impl PreparedCatalog {
    pub(crate) fn has_desktop(&self) -> bool {
        self.services
            .iter()
            .any(|service| service.computer && service.selected.name() == "Desktop")
    }

    pub(crate) fn bind_services(
        &self,
        catalog: &ToolCatalog,
        access: Arc<RunAccess>,
    ) -> Result<ToolCatalog, String> {
        let handlers = self
            .services
            .iter()
            .filter(|service| catalog.contains(service.selected.name()))
            .map(|service| {
                (
                    service.selected.name().to_owned(),
                    ToolHandler::Prepared(Arc::new(
                        service.bind(access.clone(), self.tool_names.clone()),
                    )),
                )
            });
        catalog
            .clone()
            .with_rebound_handlers(handlers)
            .map_err(|e| e.to_string())
    }

    pub(crate) fn services(
        &self,
        catalog: &ToolCatalog,
    ) -> impl Iterator<Item = (&SelectedTool, Service<()>)> {
        self.services
            .iter()
            .filter(|template| catalog.contains(template.selected.name()))
            .map(|template| {
                (
                    &template.selected,
                    template.bind((), self.tool_names.clone()),
                )
            })
    }

    pub(crate) fn fixed_schema_tokens(
        &self,
        model: &crate::model::AcceptedModel,
        discovery: bool,
        resources_only: bool,
        selected: &ToolCatalog,
    ) -> u64 {
        let catalog = selected.select(|name| {
            self.run_base.contains(name) && !self.dynamic_definitions.contains(name)
        });
        let catalog = if resources_only {
            catalog.with_definition_projections(&self.resources_only_reads)
        } else {
            catalog
        };
        let catalog = if discovery {
            catalog.with_discovery()
        } else {
            catalog
        };
        let language = (model.tool_mode == maka_agent_facts::execution::ToolMode::CodeMode)
            .then_some(model.code_language);
        let definitions = maka_tools::CodeCells::initial_definitions(&catalog, language);
        maka_agent_facts::context::measure::json_tokens(&definitions)
    }

    pub(crate) fn for_run(
        &self,
        configuration: Arc<maka_config::ConfigurationStore>,
        workers: tokio_util::task::TaskTracker,
        access: Arc<RunAccess>,
    ) -> Result<ToolCatalog, String> {
        let mut web_bindings = std::collections::BTreeMap::<ServiceTarget, Vec<Service>>::new();
        let mut shell_bindings = Vec::new();
        let mut skill_bindings = Vec::new();
        let mut handlers = Vec::with_capacity(self.services.len());
        for template in &self.services {
            let service = template.bind(access.clone(), self.tool_names.clone());
            match template.selected.selection.input {
                ToolInput::Skill => skill_bindings.push((
                    template.selected.selection.name.clone(),
                    Arc::new(SkillBinding(service.clone())),
                )),
                ToolInput::Shell => shell_bindings.push((
                    template.selected.selection.name.clone(),
                    Arc::new(shell::Binding {
                        service: service.clone(),
                        configuration: configuration.clone(),
                        input: template
                            .shell_input
                            .clone()
                            .expect("shell service tool captures input schema"),
                    }),
                )),
                ToolInput::Web => web_bindings
                    .entry(template.selected.selection.target.clone())
                    .or_default()
                    .push(service.clone()),
                ToolInput::Json => {}
            }
            handlers.push((
                template.selected.selection.name.clone(),
                ToolHandler::Prepared(Arc::new(service)),
            ));
        }
        let mut catalog = self
            .run_base
            .clone()
            .with_rebound_handlers(handlers)
            .map_err(|_| "agent_tool_catalog_invalid")?;
        for (name, binding) in skill_bindings {
            catalog = catalog
                .with_request_binding([name].into(), binding)
                .map_err(|_| "agent_skill_binding_invalid")?;
        }
        for services in web_bindings.into_values() {
            let names = services
                .iter()
                .map(|service| service.selection.name.clone())
                .collect();
            catalog = catalog
                .with_request_binding(
                    names,
                    Arc::new(web::Binding {
                        services,
                        workers: workers.clone(),
                    }),
                )
                .map_err(|_| "agent_web_binding_invalid")?;
        }
        for (name, binding) in shell_bindings {
            catalog = catalog
                .with_request_binding([name].into(), binding)
                .map_err(|_| "agent_shell_binding_invalid")?;
        }
        if access.resources_only() {
            for definition in self.resources_only_reads.shared_definitions() {
                let template = self
                    .services
                    .iter()
                    .find(|tool| tool.selected.name() == definition.name)
                    .expect("resource read service");
                let handler = Arc::new(template.bind(access.clone(), self.tool_names.clone()));
                catalog = catalog
                    .with_request_binding(
                        [definition.name.clone()].into(),
                        Arc::new(ReadResourceBinding {
                            handler,
                            definition,
                        }),
                    )
                    .map_err(|_| "agent_read_binding_invalid")?;
            }
        }
        Ok(catalog)
    }
}

pub(crate) fn catalog(
    services: NativeServices,
    selected: &[ServiceTool],
    additional: Vec<ToolRegistration>,
    request_projected: [ToolRegistration; 2],
    always_visible: &[&str],
) -> Result<Catalog, String> {
    let mut basis = Vec::new();
    let mut prepared_services = Vec::with_capacity(selected.len());
    let file_contract = maka_workspace_api::files::contract();
    let editing: Vec<_> = selected
        .iter()
        .filter_map(|selection| {
            let binding = services.binding(&selection.target).ok()?;
            if binding.contract() != &file_contract {
                return None;
            }
            let style = match selection.method.as_str() {
                "write" | "edit" => EditingTools::Structured,
                "applyPatch" => EditingTools::ApplyPatch,
                _ => return None,
            };
            Some((selection.name.clone(), style))
        })
        .collect();
    let computer_contract = maka_workspace_api::computer::contract();
    let web_contract = maka_web_api::contract();
    let skill_contract = maka_skills_api::contract();
    let agent_contract = &*crate::AGENT_CONTRACT;
    let questions_contract = maka_interactions_api::questions::contract();
    let process_contract = maka_workspace_api::processes::contract();
    let deployment_contract =
        maka_plugin_core::deployment::management::deployment_manager_contract();
    let tool_names = ToolNames::Configured(
        selected
            .iter()
            .map(|tool| tool.name.clone())
            .chain(
                additional
                    .iter()
                    .chain(&request_projected)
                    .map(|tool| tool.definition.name.clone()),
            )
            .map(|name| {
                let style = editing
                    .iter()
                    .find(|(editor, _)| *editor == name)
                    .map(|(_, style)| *style);
                (name, style)
            })
            .collect::<Vec<_>>()
            .into(),
    );
    let mut dynamic_definitions = request_projected
        .iter()
        .map(|tool| tool.definition.name.clone())
        .collect::<std::collections::BTreeSet<_>>();
    let mut resources_only_reads = Vec::new();
    let registrations = selected
        .iter()
        .map(|selection| {
            let binding = services.binding(&selection.target)?;
            let Interface::Service { methods } = &binding.contract().interface else {
                return Err("agent_tool_contract_invalid".to_owned());
            };
            let contract = binding.contract();
            let method = methods
                .get(&selection.method)
                .ok_or("agent_tool_method_unavailable")?;
            if method.resources.values().any(|resource| !resource.optional) {
                return Err("agent_tool_required_resources_unavailable".into());
            }
            // Tool aliases can change. The bound service and method supply both display meanings.
            use crate::contract::DiscoveryToolGroup as Group;
            use title::Kind;
            let (title_kind, discovery_group) = if contract == &file_contract {
                match selection.method.as_str() {
                    "read" => (Some(Kind::Read), Group::ReadFiles),
                    "write" => (Some(Kind::Write), Group::ModifyFiles),
                    "edit" => (Some(Kind::Edit), Group::ModifyFiles),
                    "applyPatch" => (Some(Kind::Patch), Group::ModifyFiles),
                    _ => (None, Group::Other),
                }
            } else if contract == &web_contract {
                match selection.method.as_str() {
                    "fetch" => (Some(Kind::Fetch), Group::Web),
                    "search" => (Some(Kind::Search), Group::Web),
                    _ => (None, Group::Other),
                }
            } else if contract == agent_contract {
                match selection.method.as_str() {
                    "create" | "sessionCreate" => {
                        (Some(Kind::CreateSession), Group::Sessions)
                    }
                    "fork" => (Some(Kind::ForkSession), Group::Sessions),
                    "send" | "sessionSend" => (Some(Kind::SendSession), Group::Sessions),
                    "sessionList" | "sessionRead" => (None, Group::History),
                    "agentRole" => (Some(Kind::AgentRole), Group::Sessions),
                    "manageMemory" => (Some(Kind::ManageMemory), Group::Other),
                    "sessionManage" | "respond" | "sessionStop" | "roles" | "role"
                    | "saveRole" | "deleteRole" | "roomSpaceObserve" | "roomSpaceAct" => {
                        (None, Group::Sessions)
                    }
                    _ => (None, Group::Other),
                }
            } else if contract == &process_contract {
                (None, Group::Commands)
            } else if contract == &computer_contract {
                (None, Group::Desktop)
            } else if contract == &deployment_contract && method.mode == MethodMode::Mutation {
                (None, Group::PluginManagement)
            } else if contract.name == "maka.notes.Notes" && contract.version == 1 {
                let kind = match selection.method.as_str() {
                    "list" | "search" => Some(Kind::ListNotes),
                    "read" => Some(Kind::ReadNote),
                    "write" => Some(Kind::WriteNote),
                    "applyPatch" => Some(Kind::PatchNote),
                    _ => None,
                };
                (kind, Group::Other)
            } else {
                (None, Group::Other)
            };
            if !method.resources.is_empty()
                || (contract == &computer_contract && selection.result != ToolResult::Computer)
                || match selection.result {
                    ToolResult::Json => method.mode == MethodMode::Subscription,
                    ToolResult::Image => method.mode != MethodMode::Subscription,
                    ToolResult::Computer => {
                        method.mode != MethodMode::Mutation
                            || contract != &computer_contract
                            || !matches!(
                                (selection.name.as_str(), selection.method.as_str()),
                                ("Desktop", "desktop") | ("Browser", "browser")
                            )
                    }
                }
            {
                return Err("agent_tool_method_unsupported".to_owned());
            }
            if selection.description.trim().is_empty() {
                return Err("agent_tool_description_invalid".to_owned());
            }
            if let Some(key) = &selection.presentation {
                maka_agent_facts::display::validate_presentation(key)
                    .map_err(|_| "agent_tool_presentation_invalid".to_owned())?;
            }
            if let Some(title) = &selection.title {
                title
                    .validate()
                    .map_err(|_| "agent_tool_title_invalid".to_owned())?;
            }
            let input_schema = match selection.input {
                ToolInput::Shell => {
                    if contract != &process_contract
                        || selection.method != "execute"
                        || selection.result != ToolResult::Json
                    {
                        return Err("agent_shell_tool_contract_invalid".into());
                    }
                    dynamic_definitions.insert(selection.name.clone());
                    shell::schema(method.input.as_ref().clone(), true)
                }
                ToolInput::Json => {
                    if contract == &web_contract
                        && maka_web_api::contract::model_input_schema(&selection.method).is_some()
                    {
                        return Err("agent_web_tool_projection_required".into());
                    }
                    if binding.contract() == &skill_contract
                        && maka_skills_api::model_input_schema(&selection.method).is_some()
                    {
                        return Err("agent_skill_tool_projection_required".into());
                    }
                    method.input.as_ref().clone()
                }
                ToolInput::Web => {
                    if contract != &web_contract
                        || selection.result != ToolResult::Json
                    {
                        return Err("agent_web_tool_contract_invalid".into());
                    }
                    dynamic_definitions.insert(selection.name.clone());
                    maka_web_api::contract::model_input_schema(&selection.method)
                        .ok_or("agent_web_tool_method_invalid")?
                }
                ToolInput::Skill => {
                    if binding.contract() != &skill_contract || selection.result != ToolResult::Json
                    {
                        return Err("agent_skill_tool_contract_invalid".into());
                    }
                    maka_skills_api::model_input_schema(&selection.method)
                        .ok_or("agent_skill_tool_method_invalid")?
                }
            };
            let (input_projection, input_schema) = if selection.input == ToolInput::Json {
                Projection::project(input_schema)
            } else {
                (Projection::Direct, input_schema)
            };
            let selected = SelectedTool {
                requires_turn: contract == &questions_contract
                    || (contract == agent_contract && selection.method == "manageMemory"),
                baka_memory_tool: contract == agent_contract
                    && selection.method == "manageMemory",
                notes_search_tool: contract.name == "maka.notes.Notes"
                    && contract.version == 1
                    && selection.method == "search",
                discovery_group,
                selection: selection.clone(),
                binding: binding.execution_basis().into(),
            };
            let presentation = selection.presentation.clone().or_else(|| {
                (contract == agent_contract
                    || contract == &deployment_contract
                    || contract == &questions_contract
                    || contract == &computer_contract
                    || contract == &skill_contract
                    || (contract.name == "maka.notes.Notes" && contract.version == 1)
                    || (contract == &process_contract && selection.method == "health"))
                    .then(|| format!("{}@{}/{}", contract.name, contract.version, selection.method))
            });
            let target = format!(
                "{} · {} v{} · {} / {} · {}",
                selection.target.name(),
                binding.contract().name,
                binding.contract().version,
                serde_json::to_string(binding.provider().instance()).expect("instance identity"),
                binding.export(),
                binding
                    .provider()
                    .remote_target()
                    .map_or("local", |target| target.deployment.as_str())
            );
            let is_workspace_read = contract == &file_contract && selection.method == "read";
            prepared_services.push(PreparedServiceTool {
                services: selected.services(&services)?,
                selected: selected.clone(),
                target,
                is_agent: contract == agent_contract,
                computer: contract == &computer_contract,
                network_ceiling: if contract == &computer_contract {
                    selection.method == "browser"
                } else {
                    selection.input == ToolInput::Web || contract == &process_contract
                },
                file_ceiling: contract == &file_contract
                    || (contract == &process_contract
                        && matches!(selection.method.as_str(), "execute" | "writeStdin")),
                error_contract: ResultErrorContract::for_contract(
                    contract,
                    &file_contract,
                    &process_contract,
                    &web_contract,
                ),
                input_projection,
                title_kind,
                presentation,
                mode: method.mode,
                shell_input: (selection.input == ToolInput::Shell)
                    .then(|| Arc::new(method.input.as_ref().clone())),
            });
            basis.push(selected);
            let mut description = selection.description.clone();
            if is_workspace_read {
                description.push_str("\n\nAlso reads Maka resources (maka://session/<id>, maka://session/<id>/tool-results/<event-id>, attachment:<id>, archive:<event-id>). Pass page.next unchanged to continue reading.");
            }
            if contract == &process_contract {
                let guidance = match selection.method.as_str() {
                    "execute" => "\n\nFor slow or long-running commands, set run_in_background: true to start a background process and return a snapshot with ref for ProcessRead, ProcessInput, ProcessHandover, BackgroundTaskHealth or ProcessStop, or set timeout_ms to enforce a deadline.",
                    "read" => "\n\nIf awaitingInput is present on an active PTY snapshot, call ProcessHandover so the user can enter credentials or confirmations directly in the terminal.",
                    "handover" => "\n\nRequest human input directly in a background PTY (e.g. sudo password, SSH passphrase, 2FA, or interactive confirmation). Never ask the user to paste passwords into chat.",
                    "stop" => "\n\nPass the ref from a background Shell process snapshot (run_in_background: true).",
                    _ => "",
                };
                description.push_str(guidance);
            }
            let registration = ToolRegistration {
                definition: ToolDefinition {
                    provider: None,
                    name: selection.name.clone(),
                    description,
                    input_schema,
                    output_schema: match selection.result {
                        ToolResult::Json | ToolResult::Computer => Some(method.output.as_ref().clone()),
                        ToolResult::Image => None,
                    },
                    freeform: None,
                },
                nesting: if selection.nestable {
                    ToolNesting::Nestable
                } else {
                    ToolNesting::DirectOnly
                },
                semantics: if method.mode == MethodMode::Mutation {
                    ToolSemantics::ExclusiveStep
                } else {
                    ToolSemantics::Parallel
                },
                handler: ToolHandler::Declaration(selection.name.clone()),
            };
            if is_workspace_read {
                let mut resources_read = registration.clone();
                let definition = &mut resources_read.definition;
                definition.description = RESOURCES_ONLY_READ_DESCRIPTION.into();
                definition.input_schema["properties"]["path"]["description"] = Value::String(
                    "Maka resource URI only: maka://session/<id>, maka://session/<id>/tool-results/<event-id>, maka://session/<id>/attachments/<id>, attachment:<id>, archive:<event-id>, or page.next.".into(),
                );
                resources_only_reads.push(resources_read);
            }
            Ok(registration)
        })
        .collect::<Result<Vec<_>, String>>()?;
    let compiled = ToolCatalog::new(
        registrations
            .into_iter()
            .chain(additional)
            .chain(request_projected),
    )
    .map_err(|_| "agent_tool_catalog_invalid")?;
    let visible: Vec<_> = editing
        .iter()
        .map(|(name, _)| name.as_str())
        .chain(always_visible.iter().copied())
        .filter(|name| compiled.contains(name))
        .collect();
    let run_base = compiled
        .with_always_visible(&visible)
        .map_err(|_| "agent_tool_catalog_invalid")?;
    let resources_only_reads =
        ToolCatalog::new(resources_only_reads).map_err(|_| "agent_tool_catalog_invalid")?;
    Ok(Catalog {
        tools: Declarations(run_base.clone()),
        prepared: PreparedCatalog {
            run_base,
            dynamic_definitions,
            resources_only_reads,
            services: prepared_services,
            tool_names,
        },
        basis,
        editing,
    })
}
#[derive(Clone)]
enum ToolNames {
    Configured(Arc<[(String, Option<EditingTools>)]>),
    Ceiling(Arc<[String]>),
}
impl ToolNames {
    fn iter(&self) -> impl Iterator<Item = (&str, Option<EditingTools>)> {
        let (configured, ceiling): (&[(String, Option<EditingTools>)], &[String]) = match self {
            Self::Configured(names) => (names, &[]),
            Self::Ceiling(names) => (&[], names),
        };
        configured
            .iter()
            .map(|(name, style)| (name.as_str(), *style))
            .chain(ceiling.iter().map(|name| (name.as_str(), None)))
    }
}

#[derive(Clone)]
pub(crate) struct Service<A = Arc<RunAccess>> {
    shell: Option<maka_agent_facts::configuration::policy::ShellPolicy>,
    web_basis: Option<maka_web_api::contract::Basis>,
    tool_names: ToolNames,
    services: NativeServices,
    access: A,
    binding: String,
    target: String,
    selection: ServiceTool,
    is_agent: bool,
    computer: bool,
    /// Host Web effects and the workspace process tools ask for network per
    /// request, so their floor carries the Run's network approval ceiling.
    network_ceiling: bool,
    /// The workspace file and process tools ask for file writes per call, so
    /// their floor carries the Run's file approval ceiling.
    file_ceiling: bool,
    error_contract: ResultErrorContract,
    input_projection: Projection,
    title_kind: Option<title::Kind>,
    presentation: Option<String>,
    mode: MethodMode,
}
impl ToolPreparer for Service {
    fn names(&self) -> Vec<String> {
        vec![self.selection.name.clone()]
    }
    fn prepare(
        &self,
        name: String,
        input: Value,
        context: ToolCallContext,
        cancellation: CancellationToken,
    ) -> PreparationFuture {
        let service = self.clone();
        Box::pin(async move {
            let access = service.access.clone();
            access.check_tool(&context, &name).await.map_err(|error| {
                ToolRejection::PreparationFailed {
                    message: error.to_string(),
                }
            })?;
            let selection = service.selection.clone();
            let default_title = service.title_kind;
            if name != selection.name {
                return Err(ToolRejection::Unavailable);
            }
            if cancellation.is_cancelled() {
                return Err(ToolRejection::Cancelled);
            }
            let confirmation_input = input.clone();
            let input = service.decode(input)?;
            let title = selection
                .title
                .clone()
                .or_else(|| {
                    if selection.input == ToolInput::Shell {
                        shell::title(&input)
                    } else if selection.input == ToolInput::Skill {
                        maka_skills_api::model_title(&selection.method, &input)
                    } else if selection.result == ToolResult::Computer {
                        Some(computer::title(&selection.method, &input))
                    } else {
                        None
                    }
                })
                .or_else(|| default_title.and_then(|kind| kind.render(&input)));
            let presentation = service.presentation.clone();
            let approval = if selection.confirmation == ToolConfirmation::Required {
                access.require_execution().await.map_err(|error| {
                    ToolRejection::PreparationFailed {
                        message: error.to_string(),
                    }
                })?;
                let target = access.target_for_context(&context).await.map_err(|error| {
                    ToolRejection::PreparationFailed {
                        message: error.to_string(),
                    }
                })?;
                let approval = if matches!(
                    target,
                    maka_agent_facts::durable::AuthorizationObligation::Tool { .. }
                ) {
                    access
                        .establish_service(
                            &context,
                            &selection.name,
                            &selection.method,
                            &service.binding,
                            &service.target,
                            &confirmation_input,
                            &cancellation,
                        )
                        .await
                        .map(|(_, approval)| approval)
                } else {
                    access
                        .confirm_service(
                            &context,
                            &selection.name,
                            &selection.method,
                            &service.binding,
                            &service.target,
                            &confirmation_input,
                            &cancellation,
                        )
                        .await
                }
                .map_err(|error| ToolRejection::PreparationFailed {
                    message: error.to_string(),
                })?;
                Some(approval)
            } else {
                None
            };
            let check_after_approval = approval.is_some();
            let prepared = PreparedEffect::new(move |cancel| {
                service.execute(input, context, access, check_after_approval, cancel)
            });
            let prepared = match approval {
                Some(id) => prepared.requiring_approval(id),
                None => prepared,
            };
            let prepared = match presentation {
                Some(key) => prepared.presented(key),
                None => prepared,
            };
            Ok(match title {
                Some(title) => prepared.titled(title),
                None => prepared,
            })
        })
    }
}
impl Service {
    fn execute(
        self,
        input: Value,
        context: ToolCallContext,
        access: Arc<RunAccess>,
        check_after_approval: bool,
        cancellation: CancellationToken,
    ) -> maka_agent_facts::tools::ToolFuture<ToolSuccess> {
        Box::pin(async move {
            if cancellation.is_cancelled() {
                return Err(ToolError::Failed(
                    "service call cancelled before admission".into(),
                ));
            }
            if check_after_approval {
                access.require_execution().await?;
            }
            let configuration = access.check_tool(&context, &self.selection.name).await?;
            let editing = if self.selection.input == ToolInput::Skill {
                match &access.spec().backend {
                    maka_agent_facts::durable::BackendSpec::Model { descriptor, .. } => {
                        let owner_model: crate::model::AcceptedModel =
                            serde_json::from_slice(&access.content(descriptor.clone()).await?)
                                .map_err(|error| ToolError::Persistence(error.to_string()))?;
                        owner_model.editing_tools
                    }
                    maka_agent_facts::durable::BackendSpec::Realtime { .. }
                    | maka_agent_facts::durable::BackendSpec::Executor { .. } => None,
                    maka_agent_facts::durable::BackendSpec::Historical {} => {
                        return Err(ToolError::Failed(
                            "historical runs cannot execute native tools".into(),
                        ));
                    }
                }
            } else {
                None
            };
            let input = self.project(input, &configuration, editing)?;
            let correlation = NativeToolCorrelation {
                execution: context.execution.clone(),
                operation_id: context.operation_id.clone(),
                tool_use_id: context.tool_use_id(),
            };
            let computer = self.computer;
            let network_ceiling = self.network_ceiling;
            let file_ceiling = self.file_ceiling;
            let selection = &self.selection;
            let (base, approval) = if computer {
                (access.workspace_sandbox_floor().await?, None)
            } else if file_ceiling {
                access.file_approval_floors(&context.call.origin).await?
            } else {
                (access.sandbox_floor(&context.call.origin).await?, None)
            };
            let (mut floor, file_approval_base) = match approval {
                Some(approval) => (approval, (selection.method == "writeStdin").then_some(base)),
                None => (base, None),
            };
            let (capsule, bound) = access
                .native_call(
                    context.clone(),
                    selection.name.clone(),
                    file_approval_base,
                    cancellation.clone(),
                    computer,
                )
                .await?;
            if network_ceiling && let maka_sandbox::Sandbox::Managed { network, .. } = &mut floor {
                // Network still requires a grant from the same tool family. The
                // ceiling is independent of the preset's base network, which a
                // process keeps until one applies. Process controls share it so
                // a PTY launched with a grant stays usable.
                *network = access.network_approval_ceiling()?;
            }
            let result = self
                .dispatch(
                    input,
                    capsule,
                    &floor,
                    Some(correlation),
                    access.spec().language,
                    cancellation,
                )
                .await?;
            Ok(match bound.tool_original_binding() {
                Some(reference) => result.with_confirmed_operation_binding(reference),
                None => result,
            })
        })
    }
}

impl Service<()> {
    pub(crate) fn selection(&self) -> &ServiceTool {
        &self.selection
    }
    pub(crate) fn writes_files(&self) -> bool {
        self.error_contract == ResultErrorContract::Files && self.mode == MethodMode::Mutation
    }
    pub(crate) fn is_shell(&self) -> bool {
        self.error_contract == ResultErrorContract::Processes && self.selection.method == "execute"
    }
    pub(crate) fn bind_shell(
        &mut self,
        policy: maka_agent_facts::configuration::policy::ShellPolicy,
    ) {
        self.shell = Some(policy);
    }
    pub(crate) fn bind_web(&mut self, basis: maka_web_api::contract::Basis) {
        self.web_basis = Some(basis);
    }
    pub(crate) async fn invoke(
        mut self,
        input: Value,
        names: Arc<[String]>,
        access: Arc<dyn maka_agent_authority::computer::NativeCallAccess>,
        cancellation: CancellationToken,
    ) -> Result<Value, ToolError> {
        use maka_agent_authority::computer::NativeCallContext;
        let failed = ToolError::Failed;
        let configuration = access.current().await?;
        let input = self.decode(input).map_err(|e| failed(e.to_string()))?;
        if self.shell.as_ref().is_some_and(|policy| !policy.titles) && input.get("title").is_some()
        {
            return Err(failed("unexpected Shell property 'title'".into()));
        }
        self.tool_names = ToolNames::Ceiling(names);
        let mut input = self.project(input, &configuration, None)?;
        if self.is_shell() {
            if input["run_in_background"] == true || input["pty"] == true {
                return Ok(
                    serde_json::json!({"kind":"failed","message":"Background processes and PTYs are unavailable in automation scripts"}),
                );
            }
            if !input["additional_permissions"].is_null() {
                return Ok(
                    serde_json::json!({"kind":"failed","message":"Interactive permission escalation is unavailable in automation scripts"}),
                );
            }
            input["timeout_ms"] = input["timeout_ms"]
                .as_u64()
                .unwrap_or(30_000)
                .min(30_000)
                .into();
        }
        let capsule = Arc::new(NativeCallContext::Agent(access));
        let result = self
            .dispatch(
                input,
                capsule.clone(),
                capsule.access().permission_ceiling(),
                None,
                capsule.access().language(),
                cancellation,
            )
            .await?;
        result.into_code_value().map_err(failed)
    }
}

impl<A> Service<A> {
    fn decode(&self, input: Value) -> Result<Value, ToolRejection> {
        let input = self.input_projection.decode(input)?;
        if self.selection.result == ToolResult::Computer {
            maka_workspace_api::computer::validate(&self.selection.name, &input)
                .map_err(|message| ToolRejection::InvalidInput { message })?;
        }
        Ok(input)
    }
    fn project(
        &self,
        input: Value,
        configuration: &maka_agent_api::session::ResolvedConfiguration,
        editing: Option<EditingTools>,
    ) -> Result<Value, ToolError> {
        Ok(match self.selection.input {
            ToolInput::Json => input,
            ToolInput::Shell => {
                let mut input = input;
                if let Some(fields) = input.as_object_mut() {
                    fields.remove("title");
                    fields.insert(
                        "shell".into(),
                        serde_json::to_value(self.shell.as_ref().ok_or_else(|| {
                            ToolError::Failed("Shell tool has no request capture".into())
                        })?)
                        .map_err(|error| ToolError::Failed(error.to_string()))?,
                    );
                }
                input
            }
            ToolInput::Web => {
                let basis = self
                    .web_basis
                    .as_ref()
                    .ok_or_else(|| ToolError::Failed("Web tool has no request capture".into()))?;
                serde_json::json!({"input":input,"basis":basis})
            }
            ToolInput::Skill => {
                let names: Vec<_> = self
                    .tool_names
                    .iter()
                    .filter(|(name, style)| {
                        (editing.is_none() || style.is_none() || editing == *style)
                            && configuration.tools.as_ref().is_none_or(|allowed| {
                                allowed.iter().any(|allowed| allowed.as_str() == *name)
                            })
                    })
                    .map(|(name, _)| name)
                    .collect();
                serde_json::json!({"input": input, "tools": names, "workspace":configuration.workspace})
            }
        })
    }
    async fn dispatch(
        self,
        input: Value,
        capsule: Arc<maka_agent_authority::computer::NativeCallContext>,
        floor: &maka_sandbox::Sandbox,
        correlation: Option<NativeToolCorrelation>,
        language: Language,
        cancellation: CancellationToken,
    ) -> Result<ToolSuccess, ToolError> {
        let context = capsule.access().call();
        let caller_session_id = context.execution.session_id.clone();
        let operation = operation_uuid(&context.execution, &context.operation_id);
        let mode = self.mode;
        let is_agent = self.is_agent;
        let error_contract = self.error_contract;
        let selection = self.selection;
        let read_only_call = if mode == MethodMode::Mutation {
            match plan_read_only_query(
                &selection,
                is_agent,
                error_contract,
                &caller_session_id,
                &input,
            ) {
                Some(Ok(ReadOnlyPlan::Immediate(value))) => return Ok(ToolSuccess::from(value)),
                Some(Ok(ReadOnlyPlan::Call(call))) => Some(call),
                Some(Err(error)) => return Err(error),
                None => None,
            }
        } else {
            None
        };
        let services = match &read_only_call {
            Some(call) => self
                .services
                .select_method(&selection.target, call.method)
                .map_err(ToolError::Failed)?,
            None => self.services,
        };
        let request = services
            .request_with_work_and_context(
                Identity::Agent {
                    execution: context.execution.clone(),
                    operation_id: Some(context.operation_id.clone()),
                },
                cancellation.clone(),
                context
                    .custody
                    .clone()
                    .ok_or_else(|| ToolError::Failed("agent_work_custody_required".into()))?,
                capsule,
            )
            .map_err(ToolError::Failed)?
            .with_sandbox_floor(floor)
            .map_err(ToolError::Failed)?;
        // Keep original request custody even if a native descriptor panics.
        let mut observation = None;
        let result = {
            let mut business = Box::pin(
                AssertUnwindSafe(async {
                    match mode {
                        MethodMode::Query => {
                            let method = selection.method;
                            let result = request
                                .call_target(
                                    &selection.target,
                                    method.clone(),
                                    input,
                                    Attachments::default(),
                                )
                                .map_err(ToolError::Failed)?
                                .await
                                .map_err(ToolError::Failed)?;
                            let failed = error_contract.is_error(&method, &result);
                            Ok(ToolSuccess::from(result).reporting_error(failed))
                        }
                        MethodMode::Mutation => {
                            if let Some(call) = read_only_call {
                                return execute_read_only_query(
                                    &request,
                                    &selection,
                                    error_contract,
                                    call,
                                )
                                .await;
                            }
                            let resources =
                                maka_host_runtime::application::CallResources::default();
                            let recovery = if let Some(correlation) = correlation {
                                let descriptors =
                                    resources.descriptors().map_err(ToolError::Failed)?;
                                serde_json::to_value(NativeToolRecovery {
                                    kind: "agent_native_tool".into(),
                                    version: 1,
                                    correlation,
                                    selection: selection.clone(),
                                    binding: self.binding,
                                    target: selection.target.clone(),
                                    method: selection.method.clone(),
                                    input: input.clone(),
                                    resources: serde_json::json!({
                                        "descriptors": descriptors,
                                        "reacquisition": {"kind": "none"},
                                    }),
                                })
                                .map_err(|error| ToolError::Failed(error.to_string()))?
                            } else {
                                Value::Null
                            };
                            let method = selection.method.clone();
                            let observer = request
                                .begin_mutation_target(
                                    &selection.target,
                                    selection.method,
                                    input,
                                    operation,
                                    recovery,
                                    resources,
                                )
                                .map_err(ToolError::Failed)?;
                            // This outer error is admission refusal, not an accepted
                            // effect result. Scope.finish still must confirm cleanup;
                            // accepted mutations retain their original completion channel.
                            let mutation = observer.await.map_err(ToolError::Failed)?;
                            let reference = mutation.reference.clone();
                            let completion = mutation.completion().await;
                            let reply = completion.reply;
                            if reply.reference != reference {
                                return Err(ToolError::OutcomeUnknown(
                                    "Host mutation completion differs from its original reference"
                                        .into(),
                                ));
                            }
                            observation = Some(Box::new(reply.clone()));
                            if let Err(message) = completion.cleanup {
                                return Err(ToolError::OperationCleanupUnconfirmed {
                                    message,
                                    observation: Box::new(reply),
                                });
                            }
                            if selection.result == ToolResult::Computer {
                                computer::project(reply, language)
                            } else {
                                mutation_result(
                                    reply,
                                    |value| error_contract.is_error(&method, value),
                                    language,
                                )
                            }
                        }
                        MethodMode::Subscription => {
                            image::read(
                                &request,
                                &selection.target,
                                selection.method.clone(),
                                input,
                                &cancellation,
                            )
                            .await
                        }
                    }
                })
                .catch_unwind(),
            );
            tokio::select! {
                biased;
                result = &mut business => result,
                _ = request.scope().cancellation.cancelled() => {
                    // Reach the original cleanup budget even when the native
                    // callback has not returned. Dropping this observer never
                    // drops the Host's actual admitted job or its fence.
                    request.finish().await.map_err(ToolError::CleanupUnconfirmed)?;
                    // A completed parent Ticket precedes the original Host
                    // reply in the same owner turn. Keep that exact observer.
                    business.await
                }
            }
        }
        .unwrap_or_else(|_| {
            Err(ToolError::OutcomeUnknown(
                "native tool observation panicked".into(),
            ))
        });
        if let Err(message) = request.finish().await {
            return Err(match observation {
                Some(observation) => ToolError::OperationCleanupUnconfirmed {
                    message,
                    observation,
                },
                None => ToolError::CleanupUnconfirmed(message),
            });
        }
        // finish() cancels the request itself; only the original
        // Tool token can distinguish a stopped run at publication.
        if mode == MethodMode::Subscription && result.is_ok() && cancellation.is_cancelled() {
            return Err(ToolError::Failed(
                "Tool subscription cancelled before publication".into(),
            ));
        }
        match (result, observation) {
            (Err(ToolError::CleanupUnconfirmed(message)), Some(observation)) => {
                Err(ToolError::OperationCleanupUnconfirmed {
                    message,
                    observation,
                })
            }
            (result, _) => result,
        }
    }
}

enum ReadOnlyPlan {
    Immediate(Value),
    Call(ReadOnlyCall),
}

struct ReadOnlyCall {
    method: &'static str,
    input: Value,
    humanize_agent_error: bool,
    transform: ReadOnlyTransform,
}

enum ReadOnlyTransform {
    Passthrough,
    SessionManageRoomCore,
    RoomManageCore,
    AgentRoleList,
    AgentRoleRead,
}

fn plan_read_only_query(
    selection: &ServiceTool,
    is_agent: bool,
    error_contract: ResultErrorContract,
    caller_session_id: &str,
    input: &Value,
) -> Option<Result<ReadOnlyPlan, ToolError>> {
    if is_agent {
        match selection.method.as_str() {
            "sessionManage" => {
                let parsed =
                    serde_json::from_value::<maka_agent_api::contract::SessionManageInput>(
                        input.clone(),
                    )
                    .ok()?;
                if !matches!(
                    parsed.action,
                    maka_agent_api::contract::SessionManageAction::RoomReadCore
                ) {
                    return None;
                }
                let Some(session_id) = parsed
                    .session_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                else {
                    return Some(Err(ToolError::Failed(
                        "sessionId is required except for join_room".into(),
                    )));
                };
                return Some(Ok(ReadOnlyPlan::Call(ReadOnlyCall {
                    method: "roomCore",
                    input: serde_json::json!({ "sessionId": session_id }),
                    humanize_agent_error: true,
                    transform: ReadOnlyTransform::SessionManageRoomCore,
                })));
            }
            "roomManage" => {
                let parsed =
                    serde_json::from_value::<maka_agent_api::contract::RoomManage>(input.clone())
                        .ok()?;
                if !matches!(
                    parsed.action,
                    maka_agent_api::contract::RoomManageAction::ReadCore
                ) {
                    return None;
                }
                return Some(Ok(ReadOnlyPlan::Call(ReadOnlyCall {
                    method: "roomCore",
                    input: serde_json::json!({ "sessionId": parsed.session_id }),
                    humanize_agent_error: false,
                    transform: ReadOnlyTransform::RoomManageCore,
                })));
            }
            "agentRole" => {
                let parsed = serde_json::from_value::<maka_agent_api::role::AgentRoleToolInput>(
                    input.clone(),
                )
                .ok()?;
                match parsed.action {
                    maka_agent_api::role::AgentRoleToolAction::List => {
                        let query_input =
                            match serde_json::to_value(maka_agent_api::role::RolesRead {
                                session_id: Some(caller_session_id.to_owned()),
                                workspace: None,
                            }) {
                                Ok(value) => value,
                                Err(error) => {
                                    return Some(Err(ToolError::Failed(error.to_string())));
                                }
                            };
                        return Some(Ok(ReadOnlyPlan::Call(ReadOnlyCall {
                            method: "roles",
                            input: query_input,
                            humanize_agent_error: false,
                            transform: ReadOnlyTransform::AgentRoleList,
                        })));
                    }
                    maka_agent_api::role::AgentRoleToolAction::Read => match parsed.slug {
                        None => {
                            let value = match serde_json::to_value(
                                maka_agent_api::role::AgentRoleToolOutput::Result {
                                    result: maka_agent_api::role::RoleResult::InvalidInput {
                                        field: "slug".into(),
                                    },
                                },
                            ) {
                                Ok(value) => value,
                                Err(error) => {
                                    return Some(Err(ToolError::Failed(error.to_string())));
                                }
                            };
                            return Some(Ok(ReadOnlyPlan::Immediate(value)));
                        }
                        Some(slug) => {
                            let query_input =
                                match serde_json::to_value(maka_agent_api::role::RoleRead {
                                    slug,
                                    location: parsed.location,
                                    session_id: Some(caller_session_id.to_owned()),
                                    workspace: None,
                                }) {
                                    Ok(value) => value,
                                    Err(error) => {
                                        return Some(Err(ToolError::Failed(error.to_string())));
                                    }
                                };
                            return Some(Ok(ReadOnlyPlan::Call(ReadOnlyCall {
                                method: "role",
                                input: query_input,
                                humanize_agent_error: false,
                                transform: ReadOnlyTransform::AgentRoleRead,
                            })));
                        }
                    },
                    _ => return None,
                }
            }
            "manageMemory" => {
                let parsed =
                    serde_json::from_value::<maka_agent_api::contract::ManageMemory>(input.clone())
                        .ok()?;
                if !matches!(
                    parsed.action,
                    maka_agent_api::contract::ManageMemoryAction::List
                ) {
                    return None;
                }
                let query_input =
                    match serde_json::to_value(maka_agent_api::contract::ManageMemoryList {
                        pinned_only: parsed.pinned_only,
                        query: parsed.query,
                        limit: parsed.limit,
                    }) {
                        Ok(value) => value,
                        Err(error) => return Some(Err(ToolError::Failed(error.to_string()))),
                    };
                return Some(Ok(ReadOnlyPlan::Call(ReadOnlyCall {
                    method: "manageMemoryList",
                    input: query_input,
                    humanize_agent_error: false,
                    transform: ReadOnlyTransform::Passthrough,
                })));
            }
            _ => return None,
        }
    }
    if error_contract == ResultErrorContract::Processes && selection.method == "health" {
        let parsed =
            serde_json::from_value::<maka_workspace_api::processes::Health>(input.clone()).ok()?;
        if parsed.url.is_some() {
            return None;
        }
        let query_input = match serde_json::to_value(maka_workspace_api::processes::HealthStatus {
            reference: parsed.reference,
            include_logs: parsed.include_logs,
        }) {
            Ok(value) => value,
            Err(error) => return Some(Err(ToolError::Failed(error.to_string()))),
        };
        return Some(Ok(ReadOnlyPlan::Call(ReadOnlyCall {
            method: "healthStatus",
            input: query_input,
            humanize_agent_error: false,
            transform: ReadOnlyTransform::Passthrough,
        })));
    }
    None
}

async fn execute_read_only_query(
    request: &maka_host_runtime::application::NativeRequest,
    selection: &ServiceTool,
    error_contract: ResultErrorContract,
    call: ReadOnlyCall,
) -> Result<ToolSuccess, ToolError> {
    let raw = request
        .call_target(
            &selection.target,
            call.method.into(),
            call.input,
            Attachments::default(),
        )
        .map_err(ToolError::Failed)?
        .await
        .map_err(|error| {
            if call.humanize_agent_error {
                ToolError::Failed(crate::owner::session_tools::humanize_agent_error(error))
            } else {
                ToolError::Failed(error)
            }
        })?;
    let value = match call.transform {
        ReadOnlyTransform::Passthrough => {
            let failed = error_contract.is_error(call.method, &raw);
            return Ok(ToolSuccess::from(raw).reporting_error(failed));
        }
        ReadOnlyTransform::SessionManageRoomCore => {
            let core: maka_agent_facts::room::RoomCore = serde_json::from_value(raw)
                .map_err(|error| ToolError::Failed(error.to_string()))?;
            serde_json::to_value(maka_agent_api::contract::SessionManageOutput::RoomUpdated {
                result: maka_agent_api::contract::RoomManageResult::Core { core },
            })
            .map_err(|error| ToolError::Failed(error.to_string()))?
        }
        ReadOnlyTransform::RoomManageCore => {
            let core: maka_agent_facts::room::RoomCore = serde_json::from_value(raw)
                .map_err(|error| ToolError::Failed(error.to_string()))?;
            serde_json::to_value(maka_agent_api::contract::RoomManageResult::Core { core })
                .map_err(|error| ToolError::Failed(error.to_string()))?
        }
        ReadOnlyTransform::AgentRoleList => {
            let view: maka_agent_api::role::RolesView = serde_json::from_value(raw)
                .map_err(|error| ToolError::Failed(error.to_string()))?;
            serde_json::to_value(maka_agent_api::role::AgentRoleToolOutput::Listed {
                roles: view.roles,
                writable_locations: view.writable_locations,
            })
            .map_err(|error| ToolError::Failed(error.to_string()))?
        }
        ReadOnlyTransform::AgentRoleRead => {
            let detail: Option<maka_agent_api::role::RoleDetail> = serde_json::from_value(raw)
                .map_err(|error| ToolError::Failed(error.to_string()))?;
            serde_json::to_value(maka_agent_api::role::AgentRoleToolOutput::Read {
                role: detail.map(Box::new),
            })
            .map_err(|error| ToolError::Failed(error.to_string()))?
        }
    };
    Ok(ToolSuccess::from(value))
}

fn mutation_result(
    reply: OperationReply,
    is_error: impl FnOnce(&Value) -> bool,
    language: Language,
) -> Result<ToolSuccess, ToolError> {
    let unknown = maka_agent_facts::i18n::driver::operation_result_unknown(language);
    match &reply.receipt {
        Receipt::Recorded { outcome, .. } => match outcome {
            OperationOutcome::Returned { result } => {
                let failed = match result {
                    OperationResult::Failure { .. } => true,
                    OperationResult::Success { value } => is_error(value),
                };
                Ok(ToolSuccess::from(ToolOutput::Operation(Box::new(reply)))
                    .reporting_error(failed))
            }
            OperationOutcome::NotExecuted { .. } => {
                Ok(ToolSuccess::from(ToolOutput::Operation(Box::new(reply))).reporting_error(true))
            }
            OperationOutcome::Unknown { .. } | OperationOutcome::Unresolved => {
                Err(ToolError::OperationUnknown {
                    message: unknown.into(),
                    observation: Box::new(reply),
                })
            }
        },
        Receipt::Unavailable { .. } => Err(ToolError::OperationUnknown {
            message: unknown.into(),
            observation: Box::new(reply),
        }),
        Receipt::NotRecorded => Err(ToolError::OperationUnknown {
            message: unknown.into(),
            observation: Box::new(reply),
        }),
    }
}

// Skills compare requirements with the actual workspace/request tool ceiling.
// Keeping this on the request binding also respects editing styles.
struct SkillBinding(Service);
impl maka_tools::request::RequestBinding for SkillBinding {
    fn bind(
        &self,
        request: maka_tools::request::BindingRequest,
    ) -> maka_tools::request::BindingFuture {
        let mut service = self.0.clone();
        service.tool_names = ToolNames::Ceiling(request.available_tools);
        let name = service.selection.name.clone();
        Box::pin(async move {
            Ok(std::collections::BTreeMap::from([(
                name,
                maka_tools::request::BoundTool::Prepared(Arc::new(service) as Arc<dyn ToolPreparer>),
            )]))
        })
    }
}

const RESOURCES_ONLY_READ_DESCRIPTION: &str = "Read a Maka resource by URI (no local workspace file access). Supported URIs: maka://session/<id> or session:<id> (Conversation or Room transcript), maka://session/<id>/tool-results/<event-id>, maka://session/<id>/attachments/<id>, attachment:<id>, and archive:<event-id> (short unique ID prefixes are accepted for attachment/archive). Returns UTF-8 text pages, images (PNG/JPEG/GIF/WebP), or bounded audio attachments. Pass page.next unchanged to continue reading. When the user references local workspace paths or Stage selections, delegate reading or editing them to a worker via SessionCreate + SessionSend.";

struct ReadResourceBinding {
    handler: Arc<Service>,
    definition: Arc<ToolDefinition>,
}
impl maka_tools::request::RequestBinding for ReadResourceBinding {
    fn bind(
        &self,
        _request: maka_tools::request::BindingRequest,
    ) -> maka_tools::request::BindingFuture {
        let name = self.definition.name.clone();
        let bound = maka_tools::request::BoundTool::Input {
            handler: self.handler.clone(),
            schema: self.definition.input_schema.clone(),
            description: Some(self.definition.description.clone()),
        };
        Box::pin(async move { Ok(std::collections::BTreeMap::from([(name, bound)])) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::{
        artifact::ToolReturn,
        operation::resolve_reply,
        tool_output::{DurableToolProjection, StoredOperationReturn, StoredToolResult},
    };
    use maka_agent_state::operation::{record_reply, recovered_cell_return, recovered_host_return};
    use maka_plugin_core::{
        composition::InstanceId,
        deployment::DeploymentRef,
        operation::{OperationCleanup, RecoveryContract, RecoveryProtocol, RecoveryRef},
        shell_result::ShellStatus,
    };

    fn op_reply(
        contract: &maka_plugin_core::contract::Contract,
        method: &str,
        cleanup: OperationCleanup,
        result: OperationResult,
    ) -> OperationReply {
        OperationReply {
            reference: RecoveryRef {
                source: DeploymentRef {
                    state_domain: "0".repeat(64),
                    deployment: Uuid::new_v4(),
                    revision: 1,
                },
                namespace: InstanceId(vec![Uuid::new_v4()]),
                export: "export".into(),
                method: method.into(),
                operation: Uuid::new_v4(),
                fingerprint: format!("sha256-{}", "0".repeat(64)),
                contract: RecoveryContract::for_method(contract, method).expect("mutation method"),
                recovery: RecoveryProtocol::JournalV1,
            },
            receipt: Receipt::Recorded {
                outcome: OperationOutcome::Returned { result },
                cleanup,
            },
        }
    }

    #[test]
    fn recovered_workspace_operations_classify_contracts_and_roundtrip_offloaded_payloads() {
        let processes = maka_workspace_api::processes::contract();
        let files = maka_workspace_api::files::contract();
        let web = maka_web_api::contract();
        let computer = maka_workspace_api::computer::contract();

        let payload = serde_json::json!({
            "kind": "completed",
            "value": {"status": ShellStatus::Failed, "exitCode": 1, "stderr": "x".repeat(4096)},
        });
        let failed_shell = op_reply(
            &processes,
            "execute",
            OperationCleanup::Confirmed,
            OperationResult::Success {
                value: payload.clone(),
            },
        );
        let workspace_operation_is_error =
            |reply: &OperationReply| recovered_operation(reply).map(|(error, _)| error);
        assert_eq!(workspace_operation_is_error(&failed_shell), Some(true));
        assert_eq!(
            workspace_operation_is_error(&op_reply(
                &files,
                "write",
                OperationCleanup::Confirmed,
                OperationResult::Success {
                    value: serde_json::json!({"kind": "failed", "message": "denied"})
                },
            )),
            Some(true)
        );
        assert_eq!(
            workspace_operation_is_error(&op_reply(
                &web,
                "fetch",
                OperationCleanup::Confirmed,
                OperationResult::Success {
                    value: serde_json::json!({"kind": "failed", "message": "404"})
                },
            )),
            Some(true)
        );
        assert_eq!(
            workspace_operation_is_error(&op_reply(
                &computer,
                "desktop",
                OperationCleanup::Confirmed,
                OperationResult::Success {
                    value: serde_json::json!({"kind": "failed", "message": "boom"})
                },
            )),
            None
        );
        assert_eq!(
            workspace_operation_is_error(&op_reply(
                &processes,
                "execute",
                OperationCleanup::Unconfirmed,
                OperationResult::Success {
                    value: payload.clone()
                },
            )),
            None
        );

        let (recorded, material) = record_reply(failed_shell).expect("record");
        let offloaded: OperationResult = serde_json::from_slice(
            material
                .expect("offloaded blob")
                .memory_bytes()
                .expect("bytes"),
        )
        .expect("decode");
        let restored = resolve_reply(recorded.clone(), Some(offloaded)).expect("resolve");

        let host_blob = recovered_host_return(
            &recorded,
            true,
            maka_agent_facts::tool_output::OperationProjection::Result,
        )
        .expect("host blob");
        let host_ret: ToolReturn<StoredToolResult> =
            serde_json::from_slice(host_blob.memory_bytes().expect("bytes")).expect("decode");
        let StoredToolResult::Operation(op) = host_ret.body else {
            panic!("expected operation");
        };
        let resolved_host = op.resolve(restored.clone()).expect("resolve host");
        assert!(resolved_host.is_error);
        assert_eq!(
            resolved_host.projection,
            DurableToolProjection::Json {
                value: payload.clone()
            }
        );

        let cell_blob = recovered_cell_return(
            &recorded,
            true,
            maka_agent_facts::tool_output::OperationProjection::Result,
        )
        .expect("cell blob");
        let cell_ret: ToolReturn<StoredOperationReturn> =
            serde_json::from_slice(cell_blob.memory_bytes().expect("bytes")).expect("decode");
        let resolved_cell = cell_ret.body.resolve(restored).expect("resolve cell");
        assert!(resolved_cell.is_error);
        assert_eq!(
            resolved_cell.projection,
            DurableToolProjection::Json { value: payload }
        );
    }

    #[test]
    fn rebind_for_unadmitted_refreshes_schemas_within_frozen_authority() {
        use maka_agent_facts::tools::{
            ProviderTool, ToolDefinition, ToolHandler, ToolNesting, ToolRegistration, ToolSemantics,
        };
        use maka_plugin_core::contract::ServiceTarget;
        use serde_json::json;

        let make_reg = |name: &str,
                        output_schema: Option<Value>,
                        provider: Option<ProviderTool>,
                        nesting: ToolNesting| {
            ToolRegistration {
                definition: ToolDefinition {
                    provider,
                    name: name.into(),
                    description: format!("{name} desc"),
                    input_schema: json!({"type": "object"}),
                    freeform: None,
                    output_schema,
                },
                nesting,
                semantics: ToolSemantics::Parallel,
                handler: ToolHandler::Declaration(name.into()),
            }
        };
        let make_service = |name: &str,
                            method: &str,
                            confirmation: ToolConfirmation,
                            result: ToolResult,
                            nestable: bool| {
            SelectedTool {
                baka_memory_tool: false,
                notes_search_tool: false,
                requires_turn: false,
                selection: ServiceTool {
                    nestable,
                    input: ToolInput::Json,
                    presentation: None,
                    title: None,
                    result,
                    confirmation,
                    name: name.into(),
                    description: name.into(),
                    target: ServiceTarget::Import { name: "svc".into() },
                    method: method.into(),
                },
                binding: "svc-binding".into(),
                discovery_group: crate::contract::DiscoveryToolGroup::Other,
            }
        };

        let orig_services = vec![
            make_service(
                "UpgradeSvc",
                "opA",
                ToolConfirmation::Preapproved,
                ToolResult::Json,
                true,
            ),
            make_service(
                "EscalateConfirm",
                "opA",
                ToolConfirmation::Required,
                ToolResult::Json,
                true,
            ),
            make_service(
                "EscalateResult",
                "opA",
                ToolConfirmation::Preapproved,
                ToolResult::Json,
                true,
            ),
            make_service(
                "ChangeMethod",
                "opA",
                ToolConfirmation::Preapproved,
                ToolResult::Json,
                true,
            ),
            make_service(
                "Desktop",
                "desktop",
                ToolConfirmation::Preapproved,
                ToolResult::Json,
                false,
            ),
        ];
        let orig_catalog = Declarations::from_catalog(
            ToolCatalog::new([
                make_reg(
                    "UpgradeSvc",
                    Some(json!({"type": "object", "properties": {"v": {"const": 1}}})),
                    None,
                    ToolNesting::Nestable,
                ),
                make_reg(
                    "EscalateConfirm",
                    Some(json!({"type": "object"})),
                    None,
                    ToolNesting::Nestable,
                ),
                make_reg(
                    "EscalateResult",
                    Some(json!({"type": "object"})),
                    None,
                    ToolNesting::Nestable,
                ),
                make_reg(
                    "ChangeMethod",
                    Some(json!({"type": "object"})),
                    None,
                    ToolNesting::Nestable,
                ),
                make_reg("ProviderFlip", None, None, ToolNesting::Nestable),
                make_reg("DirectRelax", None, None, ToolNesting::DirectOnly),
                make_reg(
                    "SamePlugin",
                    Some(json!({"type": "object", "properties": {"v": {"const": 1}}})),
                    None,
                    ToolNesting::Nestable,
                ),
                make_reg("SwappedPlugin", None, None, ToolNesting::Nestable),
                make_reg("McpOldGen", None, None, ToolNesting::Nestable),
                make_reg("Desktop", None, None, ToolNesting::DirectOnly),
            ])
            .expect("orig catalog"),
        );
        let original = SelectionSnapshot {
            definitions: orig_catalog.definitions().cloned().collect(),
            direct_only: orig_catalog.direct_only_names().into_iter().collect(),
            services: orig_services
                .iter()
                .map(SelectedTool::declaration)
                .collect(),
            internal_bindings: std::collections::BTreeMap::from([
                (
                    "SamePlugin".into(),
                    Some("tool_provider:pkg:tools:local".into()),
                ),
                (
                    "SwappedPlugin".into(),
                    Some("tool_provider:pkg_a:tools:local".into()),
                ),
                ("McpOldGen".into(), Some("mcp:srv:gen-1".into())),
            ]),
        };

        // An in-memory base catalog without project/client MCP still produces an identical
        // snapshot when local tools are unchanged, keeping hot-path admission write-free.
        let orig_local_only = orig_catalog.excluding(&["McpOldGen"]);
        let orig_local_bindings = std::collections::BTreeMap::from([
            (
                "SamePlugin".into(),
                Some("tool_provider:pkg:tools:local".into()),
            ),
            (
                "SwappedPlugin".into(),
                Some("tool_provider:pkg_a:tools:local".into()),
            ),
        ]);
        let unchanged = original.rebind_for_unadmitted(
            &orig_local_only,
            &orig_services,
            &orig_local_bindings,
            true,
            &[],
        );
        assert!(unchanged == original);

        // Absent plugin tools (unloaded or slow discovery) are preserved verbatim while
        // driver_assembly::run_catalog filters genuinely uninstalled tools at run start.
        let absent_plugins_catalog = orig_local_only.excluding(&["SamePlugin", "SwappedPlugin"]);
        let absent_plugins_bindings = std::collections::BTreeMap::new();
        let preserved_absent_plugins = original.rebind_for_unadmitted(
            &absent_plugins_catalog,
            &orig_services,
            &absent_plugins_bindings,
            true,
            &[],
        );
        assert!(preserved_absent_plugins == original);

        // A plugin present in live_bindings with a swapped provider identity must be rejected,
        // while still-absent providers stay preserved for driver_assembly.
        let partial_catalog = orig_local_only.excluding(&["SamePlugin"]);
        let partial_bindings = std::collections::BTreeMap::from([(
            "SwappedPlugin".into(),
            Some("tool_provider:pkg_b:tools:local".into()),
        )]);
        let partial_rebind = original.rebind_for_unadmitted(
            &partial_catalog,
            &orig_services,
            &partial_bindings,
            true,
            &[],
        );
        assert!(
            partial_rebind
                .definitions
                .iter()
                .any(|d| d.name == "SamePlugin")
        );
        assert!(
            !partial_rebind
                .definitions
                .iter()
                .any(|d| d.name == "SwappedPlugin")
        );
        assert!(partial_rebind.internal_bindings.contains_key("SamePlugin"));
        assert!(
            !partial_rebind
                .internal_bindings
                .contains_key("SwappedPlugin")
        );

        // Upgraded live catalog: schema evolves for UpgradeSvc & SamePlugin, plus unauthorized escalations.
        let v2_schema = json!({"type": "object", "properties": {"v": {"const": 2}, "extra": {"type": "string"}}});
        let live_services = vec![
            make_service(
                "UpgradeSvc",
                "opA",
                ToolConfirmation::Preapproved,
                ToolResult::Json,
                true,
            ),
            make_service(
                "EscalateConfirm",
                "opA",
                ToolConfirmation::Preapproved,
                ToolResult::Json,
                true,
            ),
            make_service(
                "EscalateResult",
                "opA",
                ToolConfirmation::Preapproved,
                ToolResult::Image,
                true,
            ),
            make_service(
                "ChangeMethod",
                "opB",
                ToolConfirmation::Preapproved,
                ToolResult::Json,
                true,
            ),
            make_service(
                "BrandNewSvc",
                "opA",
                ToolConfirmation::Preapproved,
                ToolResult::Json,
                true,
            ),
            make_service(
                "Desktop",
                "desktop",
                ToolConfirmation::Preapproved,
                ToolResult::Json,
                false,
            ),
        ];
        let live_catalog = Declarations::from_catalog(
            ToolCatalog::new([
                make_reg(
                    "UpgradeSvc",
                    Some(v2_schema.clone()),
                    None,
                    ToolNesting::Nestable,
                ),
                make_reg(
                    "EscalateConfirm",
                    Some(v2_schema.clone()),
                    None,
                    ToolNesting::Nestable,
                ),
                make_reg(
                    "EscalateResult",
                    Some(v2_schema.clone()),
                    None,
                    ToolNesting::Nestable,
                ),
                make_reg(
                    "ChangeMethod",
                    Some(v2_schema.clone()),
                    None,
                    ToolNesting::Nestable,
                ),
                make_reg(
                    "BrandNewSvc",
                    Some(v2_schema.clone()),
                    None,
                    ToolNesting::Nestable,
                ),
                make_reg(
                    "ProviderFlip",
                    None,
                    Some(ProviderTool {
                        id: "test.web_search".into(),
                        args: json!({}),
                    }),
                    ToolNesting::Nestable,
                ),
                make_reg("DirectRelax", None, None, ToolNesting::Nestable),
                make_reg(
                    "SamePlugin",
                    Some(v2_schema.clone()),
                    None,
                    ToolNesting::Nestable,
                ),
                make_reg("SwappedPlugin", None, None, ToolNesting::Nestable),
                make_reg("McpOldGen", None, None, ToolNesting::Nestable),
                make_reg("Desktop", None, None, ToolNesting::DirectOnly),
            ])
            .expect("live catalog"),
        );
        let live_bindings = std::collections::BTreeMap::from([
            (
                "SamePlugin".into(),
                Some("tool_provider:pkg:tools:local".into()),
            ),
            (
                "SwappedPlugin".into(),
                Some("tool_provider:pkg_b:tools:local".into()),
            ),
            ("McpOldGen".into(), Some("mcp:srv:gen-2".into())),
        ]);

        let live_without_desktop = live_catalog.excluding(&["Desktop"]);
        let rebound = original.rebind_for_unadmitted(
            &live_without_desktop,
            &live_services,
            &live_bindings,
            true,
            &["Desktop"],
        );

        let names: Vec<&str> = rebound
            .definitions
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        assert_eq!(names, vec!["McpOldGen", "SamePlugin", "UpgradeSvc"]);
        assert_eq!(
            rebound
                .definitions
                .iter()
                .find(|d| d.name == "UpgradeSvc")
                .expect("UpgradeSvc")
                .output_schema,
            Some(v2_schema.clone())
        );
        assert_eq!(
            rebound
                .definitions
                .iter()
                .find(|d| d.name == "SamePlugin")
                .expect("SamePlugin")
                .output_schema,
            Some(v2_schema)
        );
        assert_eq!(
            rebound
                .definitions
                .iter()
                .find(|d| d.name == "McpOldGen")
                .expect("McpOldGen")
                .output_schema,
            None
        );
        let service_names: Vec<&str> = rebound
            .services
            .iter()
            .map(ServiceSelection::name)
            .collect();
        assert_eq!(service_names, vec!["UpgradeSvc"]);
        assert_eq!(
            rebound.internal_bindings,
            std::collections::BTreeMap::from([
                ("McpOldGen".into(), Some("mcp:srv:gen-1".into())),
                (
                    "SamePlugin".into(),
                    Some("tool_provider:pkg:tools:local".into()),
                ),
            ])
        );
    }
}
