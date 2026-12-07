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

//! Dynamic Agent tool discovery and per-run execution for bound
//! `maka.agent.ToolProvider` plugin instances (JS Host or Native Rust).

use super::access::RunAccess;
use maka_agent_api::tool_provider::{
    CallToolInput, CallToolOutput, IMPORT, ListToolsInput, ListToolsOutput,
};
use maka_agent_authority::permissions::Access;
use maka_agent_facts::{
    tool_call::ToolRejection,
    tool_output::{DurableToolProjection, ToolOutput, ToolSuccess},
    tools::{
        PreparationFuture, PreparedEffect, ToolCallContext, ToolDefinition, ToolError, ToolHandler,
        ToolNesting, ToolPreparer, ToolRegistration, ToolSemantics,
    },
};
use maka_host_runtime::application::{Attachments, NativeRequest, NativeServices};
use maka_plugin_core::operation::{OperationOutcome, OperationReply, OperationResult, Receipt};
use maka_tool_catalog::input::Projection;
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);
const DISCOVERY_FINISH_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone)]
struct ProviderBinding {
    provider_index: usize,
    tool_name: String,
    input_projection: Projection,
    presentation: Option<String>,
}

pub(super) struct Registry {
    services: NativeServices,
    bindings: Vec<ProviderBinding>,
}

impl Registry {
    pub(super) fn for_run(
        &self,
        access: Arc<RunAccess>,
        declarations: &crate::tools::Declarations,
        tools: maka_tools::ToolCatalog,
    ) -> Result<maka_tools::ToolCatalog, String> {
        let handlers: Vec<_> = self
            .bindings
            .iter()
            .filter(|binding| declarations.as_catalog().contains(&binding.tool_name))
            .map(|binding| {
                (
                    binding.tool_name.clone(),
                    ToolHandler::Prepared(Arc::new(RunProviderTool {
                        binding: binding.clone(),
                        services: self.services.clone(),
                        access: access.clone(),
                    })),
                )
            })
            .collect();
        if handlers.is_empty() {
            return Ok(tools);
        }
        let names: Vec<_> = handlers.iter().map(|(name, _)| name.as_str()).collect();
        tools
            .excluding(&names)
            .with_rebound_from(declarations.as_catalog(), handlers)
            .map_err(|error| error.to_string())
    }
}

fn require_compatible_floor(floor: &maka_sandbox::Sandbox) -> Result<(), &'static str> {
    if crate::mcp::floor_allows_mcp(floor) {
        Ok(())
    } else {
        Err(
            "IsolationUnavailable: this plugin tool provider cannot prove compatibility with the Run's sandbox floor",
        )
    }
}

struct RunProviderTool {
    binding: ProviderBinding,
    services: NativeServices,
    access: Arc<RunAccess>,
}

impl ToolPreparer for RunProviderTool {
    fn names(&self) -> Vec<String> {
        vec![self.binding.tool_name.clone()]
    }

    fn prepare(
        &self,
        name: String,
        input: Value,
        context: ToolCallContext,
        cancellation: CancellationToken,
    ) -> PreparationFuture {
        let binding = self.binding.clone();
        let services = self.services.clone();
        let access = self.access.clone();
        Box::pin(async move {
            access.target_for_context(&context).await.map_err(|error| {
                ToolRejection::PreparationFailed {
                    message: error.to_string(),
                }
            })?;
            if name != binding.tool_name {
                return Err(ToolRejection::Unavailable);
            }
            if cancellation.is_cancelled() {
                return Err(ToolRejection::Cancelled);
            }
            let floor = access
                .sandbox_floor(&context.call.origin)
                .await
                .map_err(|error| ToolRejection::PreparationFailed {
                    message: error.to_string(),
                })?;
            require_compatible_floor(&floor).map_err(|message| ToolRejection::PolicyDenied {
                message: message.into(),
            })?;
            let input = binding.input_projection.decode(input)?;
            let live = access.live_configuration().await.map_err(|error| {
                ToolRejection::PreparationFailed {
                    message: error.to_string(),
                }
            })?;
            if !crate::mcp::permitted(&live, &name) {
                return Err(ToolRejection::PolicyDenied {
                    message: "plugin tool is outside the current session permissions".into(),
                });
            }
            let presentation = binding.presentation.clone();
            let prepared = PreparedEffect::new(move |cancel| {
                Box::pin(async move {
                    access.target_for_context(&context).await?;
                    let floor = access.sandbox_floor(&context.call.origin).await?;
                    require_compatible_floor(&floor)
                        .map_err(|message| ToolError::Failed(message.into()))?;
                    let live = access.live_configuration().await?;
                    if !crate::mcp::permitted(&live, &name) {
                        return Err(ToolError::Failed(
                            "plugin tool permissions changed before dispatch".into(),
                        ));
                    }
                    let session_id = context.execution.session_id.clone();
                    let workspace_path = Some(live.workspace.path.clone());
                    let operation =
                        crate::tools::operation_uuid(&context.execution, &context.operation_id);
                    let request = services
                        .request_with_work(
                            maka_capabilities::call::Identity::Agent {
                                execution: context.execution,
                                operation_id: Some(context.operation_id),
                            },
                            cancel,
                            access.custody().clone(),
                        )
                        .map_err(ToolError::Failed)?
                        .with_sandbox_floor(&floor)
                        .map_err(ToolError::Failed)?;
                    dispatch_call(
                        request,
                        binding.provider_index,
                        CallToolInput {
                            name,
                            arguments: input,
                            session_id,
                            workspace_path,
                        },
                        operation,
                    )
                    .await
                })
            });
            Ok(match presentation {
                Some(key) => prepared.presented(key),
                None => prepared,
            })
        })
    }
}
async fn dispatch_call(
    request: NativeRequest,
    provider_index: usize,
    call_input: CallToolInput,
    operation: Uuid,
) -> Result<ToolSuccess, ToolError> {
    let payload = serde_json::to_value(call_input).map_err(|e| ToolError::Failed(e.to_string()))?;
    let observer = match request.begin_mutation(
        IMPORT,
        provider_index,
        "callTool".into(),
        payload,
        operation,
        Value::Null,
        Attachments::default(),
    ) {
        Ok(fut) => fut,
        Err(error) => {
            if let Err(cleanup) = request.finish().await {
                return Err(ToolError::CleanupUnconfirmed(cleanup));
            }
            return Err(ToolError::Failed(error));
        }
    };
    let mutation = match observer.await {
        Ok(mutation) => mutation,
        Err(error) => {
            if let Err(cleanup) = request.finish().await {
                return Err(ToolError::CleanupUnconfirmed(cleanup));
            }
            return Err(ToolError::Failed(error));
        }
    };
    let reference = mutation.reference.clone();
    let completion = mutation.completion().await;
    let reply = completion.reply;
    let request_cleanup = request.finish().await;
    if reply.reference != reference {
        return Err(ToolError::OutcomeUnknown(
            "Host mutation completion differs from its original reference".into(),
        ));
    }
    if let Err(message) = completion.cleanup {
        return Err(ToolError::OperationCleanupUnconfirmed {
            message,
            observation: Box::new(reply),
        });
    }
    if let Err(message) = request_cleanup {
        return Err(ToolError::OperationCleanupUnconfirmed {
            message,
            observation: Box::new(reply),
        });
    }
    decode_reply(reply)
}

fn decode_reply(reply: OperationReply) -> Result<ToolSuccess, ToolError> {
    match &reply.receipt {
        Receipt::Recorded {
            outcome: OperationOutcome::Returned { result },
            ..
        } => match result {
            OperationResult::Success { value } => {
                let parsed: Result<CallToolOutput, _> = serde_json::from_value(value.clone());
                let raw = ToolOutput::Operation(Box::new(reply));
                match parsed {
                    Ok(out) if out.is_error => {
                        let text = out
                            .content
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| out.content.to_string());
                        Ok(
                            ToolSuccess::projected(raw, DurableToolProjection::Text { text })
                                .reporting_error(true),
                        )
                    }
                    Ok(out) => Ok(ToolSuccess::projected(
                        raw,
                        DurableToolProjection::Json { value: out.content },
                    )),
                    Err(error) => Ok(ToolSuccess::projected(
                        raw,
                        DurableToolProjection::Text {
                            text: format!("invalid plugin tool output: {error}"),
                        },
                    )
                    .reporting_error(true)),
                }
            }
            OperationResult::Failure { diagnostic } => {
                let text = diagnostic.clone();
                Ok(ToolSuccess::projected(
                    ToolOutput::Operation(Box::new(reply)),
                    DurableToolProjection::Text { text },
                )
                .reporting_error(true))
            }
        },
        Receipt::Recorded {
            outcome: OperationOutcome::NotExecuted { .. },
            ..
        } => Ok(ToolSuccess::projected(
            ToolOutput::Operation(Box::new(reply)),
            DurableToolProjection::Text {
                text: "plugin tool call was not executed".into(),
            },
        )
        .reporting_error(true)),
        Receipt::Recorded {
            outcome: OperationOutcome::Unresolved,
            ..
        } => Err(ToolError::OperationUnknown {
            message: "plugin tool call outcome is unresolved".into(),
            observation: Box::new(reply),
        }),
        Receipt::Recorded {
            outcome: OperationOutcome::Unknown { diagnostic },
            ..
        } => Err(ToolError::OperationUnknown {
            message: diagnostic.clone(),
            observation: Box::new(reply),
        }),
        Receipt::NotRecorded => Err(ToolError::OperationUnknown {
            message: "plugin tool call receipt was not recorded".into(),
            observation: Box::new(reply),
        }),
        Receipt::Unavailable { diagnostic } => Err(ToolError::OperationUnknown {
            message: diagnostic.clone(),
            observation: Box::new(reply),
        }),
    }
}

pub(super) async fn load(
    services: &NativeServices,
    catalog: &mut crate::tools::Declarations,
) -> (
    Registry,
    Vec<ToolDefinition>,
    BTreeMap<String, Option<String>>,
) {
    load_with_timeout(services, catalog, DISCOVERY_TIMEOUT).await
}

async fn load_with_timeout(
    services: &NativeServices,
    catalog: &mut crate::tools::Declarations,
    timeout: Duration,
) -> (
    Registry,
    Vec<ToolDefinition>,
    BTreeMap<String, Option<String>>,
) {
    let mut definitions = Vec::new();
    let mut bindings = Vec::new();
    let mut internal_bindings = BTreeMap::new();

    let provider_identities: Vec<String> = services
        .imports()
        .find(|(name, _)| *name == IMPORT)
        .map(|(_, bound)| {
            bound
                .iter()
                .map(|binding| {
                    format!(
                        "tool_provider:{}:{}:{}",
                        serde_json::to_string(binding.provider().instance())
                            .expect("instance identity"),
                        binding.export(),
                        binding
                            .provider()
                            .remote_target()
                            .map_or("local", |target| target.deployment.as_str()),
                    )
                })
                .collect()
        })
        .unwrap_or_default();

    for (provider_index, provider_identity) in provider_identities.into_iter().enumerate() {
        let cancel = CancellationToken::new();
        let Ok(request) =
            services.request(maka_capabilities::call::Identity::Native, cancel.clone())
        else {
            continue;
        };
        let list_input =
            serde_json::to_value(ListToolsInput::default()).expect("ListToolsInput serializes");
        let call = match request.call(
            IMPORT,
            provider_index,
            "listTools".into(),
            list_input,
            Attachments::default(),
        ) {
            Ok(fut) => fut,
            Err(error) => {
                tracing::warn!(
                    target: "maka_agent_native::tool_providers",
                    provider_index,
                    %error,
                    "failed to query plugin tool provider"
                );
                let _ = request.finish().await;
                continue;
            }
        };
        let value = match tokio::time::timeout(timeout, call).await {
            Ok(Ok(value)) => {
                let _ = request.finish().await;
                value
            }
            Ok(Err(error)) => {
                tracing::warn!(
                    target: "maka_agent_native::tool_providers",
                    provider_index,
                    %error,
                    "plugin tool provider listTools failed"
                );
                let _ = request.finish().await;
                continue;
            }
            Err(_) => {
                tracing::warn!(
                    target: "maka_agent_native::tool_providers",
                    provider_index,
                    timeout_ms = timeout.as_millis() as u64,
                    "plugin tool provider listTools timed out; skipping provider"
                );
                cancel.cancel();
                let _ = tokio::time::timeout(DISCOVERY_FINISH_TIMEOUT, request.finish()).await;
                continue;
            }
        };
        let output: ListToolsOutput = match serde_json::from_value(value) {
            Ok(output) => output,
            Err(error) => {
                tracing::warn!(
                    target: "maka_agent_native::tool_providers",
                    provider_index,
                    %error,
                    "invalid ListToolsOutput from plugin tool provider"
                );
                continue;
            }
        };
        for tool in output.tools {
            if tool.name.trim().is_empty() || tool.description.trim().is_empty() {
                tracing::warn!(
                    target: "maka_agent_native::tool_providers",
                    provider_index,
                    tool = %tool.name,
                    "skipping plugin tool with empty name or description"
                );
                continue;
            }
            if let Some(key) = tool.presentation.as_deref()
                && let Err(error) = maka_agent_facts::display::validate_presentation(key)
            {
                tracing::warn!(
                    target: "maka_agent_native::tool_providers",
                    provider_index,
                    tool = %tool.name,
                    presentation = %key,
                    %error,
                    "skipping plugin tool with invalid presentation key"
                );
                continue;
            }
            let (input_projection, input_schema) = Projection::project(tool.input_schema);
            let definition = ToolDefinition {
                provider: None,
                name: tool.name.clone(),
                description: tool.description,
                input_schema,
                output_schema: None,
                freeform: None,
            };
            let registration = ToolRegistration {
                definition: definition.clone(),
                nesting: if tool.nestable {
                    ToolNesting::Nestable
                } else {
                    ToolNesting::DirectOnly
                },
                semantics: ToolSemantics::ExclusiveStep,
                handler: ToolHandler::Declaration(tool.name.clone()),
            };
            match catalog
                .clone()
                .with_additional(std::iter::once(registration))
            {
                Ok(next) => {
                    *catalog = next;
                    definitions.push(definition);
                    internal_bindings.insert(tool.name.clone(), Some(provider_identity.clone()));
                    bindings.push(ProviderBinding {
                        provider_index,
                        tool_name: tool.name,
                        input_projection,
                        presentation: tool.presentation,
                    });
                }
                Err(error) => {
                    tracing::warn!(
                        target: "maka_agent_native::tool_providers",
                        provider_index,
                        tool = %tool.name,
                        %error,
                        "skipping invalid or colliding plugin tool"
                    );
                }
            }
        }
    }

    (
        Registry {
            services: services.clone(),
            bindings,
        },
        definitions,
        internal_bindings,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_api::tool_provider::{
        CallToolInput, CallToolOutput, ListToolsOutput, ProvidedTool, contract,
    };
    use maka_agent_facts::durable::{ExecutionIdentity, RunId};
    use maka_event_log::{
        ROOT_MIGRATIONS,
        root::{RootNamespaces, RootOwner},
        root_store::RootStore,
    };
    use maka_host_runtime::application::{
        Handler, HandlerError, HandlerResult, HandlerValue, NativeActivation, NativeRegistry,
        host::{Configuration, Host, LifecycleMode, Options},
    };
    use maka_packages::Package;
    use maka_plugin_core::{
        contract::{Availability, Cardinality, Contract, Export, Import, Interface, Transport},
        package::{Declaration, EntryDeclaration, Implementation},
        runtime::Published,
    };
    use maka_sandbox::Sandbox;
    use serde_json::json;
    use std::collections::BTreeMap;
    use tokio::sync::oneshot;

    fn make_pkg(id: &str, declaration: Declaration) -> Package {
        let manifest = json!({
            "schemaVersion": 1,
            "id": id,
            "displayName": id,
            "description": "test",
            "application": declaration,
        });
        let mut files = BTreeMap::new();
        files.insert(
            "maka.extension.json".into(),
            serde_json::to_vec(&manifest).unwrap(),
        );
        Package::new(files).unwrap()
    }

    struct HealthyProvider;
    impl Handler for HealthyProvider {
        fn call(
            &self,
            method: String,
            input: Value,
            context: maka_host_runtime::application::Context,
        ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
            Box::pin(async move {
                match method.as_str() {
                    "listTools" => Ok(HandlerValue::Json(
                        serde_json::to_value(ListToolsOutput {
                            tools: vec![
                                ProvidedTool {
                                    name: "Read".into(),
                                    description: "colliding builtin".into(),
                                    input_schema: json!({"type": "object"}),
                                    nestable: false,
                                    presentation: None,
                                },
                                ProvidedTool {
                                    name: "exec".into(),
                                    description: "reserved code mode name".into(),
                                    input_schema: json!({"type": "object"}),
                                    nestable: true,
                                    presentation: None,
                                },
                                ProvidedTool {
                                    name: "BadSchemaTool".into(),
                                    description: "broken schema".into(),
                                    input_schema: json!({"type": 12345}),
                                    nestable: true,
                                    presentation: None,
                                },
                                ProvidedTool {
                                    name: "BadPresentationTool".into(),
                                    description: "invalid presentation key".into(),
                                    input_schema: json!({"type": "object"}),
                                    nestable: true,
                                    presentation: Some("invalid presentation key".into()),
                                },
                                ProvidedTool {
                                    name: "ArtifactCreate".into(),
                                    description: "create artifact".into(),
                                    input_schema: json!({"type": "object"}),
                                    nestable: true,
                                    presentation: Some(
                                        "openartifacts.open-artifacts@1/ArtifactCreate".into(),
                                    ),
                                },
                            ],
                        })
                        .unwrap(),
                    )),
                    "callTool" => {
                        let req: CallToolInput = serde_json::from_value(input).unwrap();
                        if req.arguments.get("fail").and_then(Value::as_bool) == Some(true) {
                            return Ok(HandlerValue::Json(
                                serde_json::to_value(CallToolOutput {
                                    content: json!("artifact rejected"),
                                    is_error: true,
                                })
                                .unwrap(),
                            ));
                        }
                        Ok(HandlerValue::Json(
                            serde_json::to_value(CallToolOutput {
                                content: json!({
                                    "tool": req.name,
                                    "session": req.session_id,
                                    "workspace": req.workspace_path,
                                    "args": req.arguments,
                                    "sandbox": format!("{:?}", context.scope().sandbox_floor()),
                                }),
                                is_error: false,
                            })
                            .unwrap(),
                        ))
                    }
                    other => Err(HandlerError::Returned {
                        diagnostic: format!("unexpected method {other}"),
                    }),
                }
            })
        }
    }

    struct BrokenProvider;
    impl Handler for BrokenProvider {
        fn call(
            &self,
            _method: String,
            _input: Value,
            _context: maka_host_runtime::application::Context,
        ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
            Box::pin(async {
                Err(HandlerError::Returned {
                    diagnostic: "provider crashed".into(),
                })
            })
        }
    }

    struct HungProvider;
    impl Handler for HungProvider {
        fn call(
            &self,
            _method: String,
            _input: Value,
            context: maka_host_runtime::application::Context,
        ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
            Box::pin(async move {
                context.scope().cancellation.cancelled().await;
                Err(HandlerError::Returned {
                    diagnostic: "cancelled".into(),
                })
            })
        }
    }

    #[test]
    fn floor_policy_blocks_isolated_runs_and_unknown_receipts_preserve_outcome_unknown() {
        assert!(require_compatible_floor(&Sandbox::Disabled).is_ok());
        assert!(
            require_compatible_floor(&Sandbox::External {
                network: maka_sandbox::Network::Denied,
            })
            .is_err()
        );
        let sample_ref = maka_plugin_core::operation::RecoveryRef {
            source: maka_plugin_core::deployment::DeploymentRef {
                state_domain: "domain".into(),
                deployment: Uuid::new_v4(),
                revision: 1,
            },
            namespace: maka_plugin_core::composition::InstanceId(vec![Uuid::new_v4()]),
            export: "tools".into(),
            method: "callTool".into(),
            operation: Uuid::new_v4(),
            fingerprint: "fp".into(),
            contract: maka_plugin_core::operation::RecoveryContract::for_method(
                &contract(),
                "callTool",
            )
            .unwrap(),
            recovery: maka_plugin_core::operation::RecoveryProtocol::JournalV1,
        };
        let not_recorded = decode_reply(OperationReply {
            reference: sample_ref.clone(),
            receipt: Receipt::NotRecorded,
        });
        assert!(matches!(
            not_recorded,
            Err(ToolError::OperationUnknown { ref observation, .. })
                if observation.reference == sample_ref
        ));
        let unavailable = decode_reply(OperationReply {
            reference: sample_ref.clone(),
            receipt: Receipt::Unavailable {
                diagnostic: "journal unavailable".into(),
            },
        });
        assert!(matches!(
            unavailable,
            Err(ToolError::OperationUnknown { ref observation, .. })
                if observation.reference == sample_ref
        ));
    }

    #[tokio::test]
    async fn isolates_bad_tools_and_hung_providers_and_dispatches_with_sandbox_floor() {
        let make_provider_pkg = |id: &str| {
            make_pkg(
                id,
                Declaration {
                    host: Some(EntryDeclaration {
                        implementation: Implementation::Native {
                            implementation: id.into(),
                        },
                        configuration: json!({"type": "object"}).into(),
                        imports: BTreeMap::new(),
                        exports: BTreeMap::from([(
                            "tools".into(),
                            Export {
                                contract: contract(),
                                availability: Availability::Required,
                            },
                        )]),
                    }),
                    hosts: BTreeMap::new(),
                    ui: None,
                    composition: None,
                },
            )
        };
        let healthy_pkg = make_provider_pkg("test.provider.healthy");
        let broken_pkg = make_provider_pkg("test.provider.broken");
        let hung_pkg = make_provider_pkg("test.provider.hung");

        let probe_contract = Contract {
            name: "test.Consumer".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::new(),
            },
        };
        let consumer_pkg = make_pkg(
            "test.consumer",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.consumer".into(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::from([
                        (
                            IMPORT.into(),
                            Import {
                                contract: contract(),
                                cardinality: Cardinality::Many { min: 0, max: 32 },
                            },
                        ),
                        (
                            "endpoint".into(),
                            Import {
                                contract: contract(),
                                cardinality: Cardinality::One,
                            },
                        ),
                    ]),
                    exports: BTreeMap::from([(
                        "consumer".into(),
                        Export {
                            contract: probe_contract.clone(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );

        let (tx, rx) = oneshot::channel::<NativeServices>();
        let tx = Arc::new(tokio::sync::Mutex::new(Some(tx)));

        let mut native = NativeRegistry::default();
        native
            .insert(
                "test.provider.healthy".into(),
                Arc::new(|_, _| {
                    Box::pin(async {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "tools".into(),
                                Published {
                                    contract: contract(),
                                    value: Arc::new(HealthyProvider) as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();
        native
            .insert(
                "test.provider.broken".into(),
                Arc::new(|_, _| {
                    Box::pin(async {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "tools".into(),
                                Published {
                                    contract: contract(),
                                    value: Arc::new(BrokenProvider) as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();
        native
            .insert(
                "test.provider.hung".into(),
                Arc::new(|_, _| {
                    Box::pin(async {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "tools".into(),
                                Published {
                                    contract: contract(),
                                    value: Arc::new(HungProvider) as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();
        let probe_contract_clone = probe_contract.clone();
        native
            .insert(
                "test.consumer".into(),
                Arc::new(move |ctx, _| {
                    let tx = tx.clone();
                    let probe_contract_clone = probe_contract_clone.clone();
                    Box::pin(async move {
                        if let Some(sender) = tx.lock().await.take() {
                            let _ = sender.send(ctx.services());
                        }
                        struct Dummy;
                        impl Handler for Dummy {
                            fn call(
                                &self,
                                _: String,
                                _: Value,
                                _: maka_host_runtime::application::Context,
                            ) -> futures_util::future::BoxFuture<'static, HandlerResult>
                            {
                                Box::pin(async { Ok(HandlerValue::Json(Value::Null)) })
                            }
                        }
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "consumer".into(),
                                Published {
                                    contract: probe_contract_clone,
                                    value: Arc::new(Dummy) as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let root = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());
        let deployment = Uuid::new_v4();
        let consumer_key = Uuid::new_v4();
        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "broken": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": broken_pkg.application_ref()},
                            "usePackage": "host"
                        },
                        "hung": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": hung_pkg.application_ref()},
                            "usePackage": "host"
                        },
                        "healthy": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": healthy_pkg.application_ref()},
                            "usePackage": "host"
                        },
                        "consumer": {
                            "key": consumer_key,
                            "package": {"source": "pinned", "package": consumer_pkg.application_ref()},
                            "usePackage": "host",
                            "bindings": {
                                "toolProviders": [
                                    {"kind": "instance", "path": ["broken"], "export": "tools"},
                                    {"kind": "instance", "path": ["hung"], "export": "tools"},
                                    {"kind": "instance", "path": ["healthy"], "export": "tools"}
                                ],
                                "endpoint": [
                                    {"kind": "instance", "path": ["healthy"], "export": "tools"}
                                ]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![broken_pkg, hung_pkg, healthy_pkg, consumer_pkg],
            )
            .await
            .unwrap();

        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "tools": {
                    "consumer": [consumer_key],
                    "import": "endpoint",
                    "grant": { "methods": ["listTools"], "recovery": false }
                }
            }))
            .unwrap(),
            product_methods: Default::default(),
        };
        store
            .select_committed_application_launch(
                source,
                serde_json::to_value(&configuration).unwrap(),
            )
            .await
            .unwrap();

        let _host = Host::open_with_options(
            store.clone(),
            deployment,
            native,
            None,
            configuration,
            Options {
                lifecycle_mode: LifecycleMode::Ephemeral,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let services = rx.await.unwrap();
        let builtin_read = ToolRegistration {
            definition: ToolDefinition {
                provider: None,
                name: "Read".into(),
                description: "builtin read".into(),
                input_schema: json!({"type": "object"}),
                output_schema: None,
                freeform: None,
            },
            nesting: ToolNesting::Nestable,
            semantics: ToolSemantics::Parallel,
            handler: ToolHandler::Declaration("Read".into()),
        };
        let mut catalog = crate::tools::Declarations::from_catalog(
            maka_tools::ToolCatalog::new(std::iter::once(builtin_read)).unwrap(),
        );
        let (registry, defs, frozen_bindings) =
            load_with_timeout(&services, &mut catalog, Duration::from_millis(120)).await;

        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].name, "ArtifactCreate");
        assert!(catalog.as_catalog().contains("ArtifactCreate"));
        assert!(!catalog.as_catalog().contains("BadSchemaTool"));
        assert!(!catalog.as_catalog().contains("BadPresentationTool"));
        assert!(!catalog.as_catalog().contains("exec"));
        assert_eq!(registry.bindings.len(), 1);
        assert_eq!(
            registry.bindings[0].presentation.as_deref(),
            Some("openartifacts.open-artifacts@1/ArtifactCreate")
        );
        let bound_id = frozen_bindings
            .get("ArtifactCreate")
            .and_then(|v| v.as_deref())
            .expect("plugin tool must freeze stable provider identity");
        assert!(
            bound_id.starts_with("tool_provider:") && bound_id.ends_with(":tools:local"),
            "unexpected frozen provider identity: {bound_id}"
        );

        let execution = ExecutionIdentity {
            session_id: "session-42".into(),
            turn_id: "turn-1".into(),
            run_id: RunId::new(),
        };
        let op = crate::tools::operation_uuid(&execution, "op-1");
        let req = services
            .request(
                maka_capabilities::call::Identity::Agent {
                    execution: execution.clone(),
                    operation_id: Some("op-1".into()),
                },
                CancellationToken::new(),
            )
            .unwrap()
            .with_sandbox_floor(&Sandbox::Disabled)
            .unwrap();
        // Healthy ToolProvider bindings stored in mcp::Catalog.bindings must NOT be
        // misclassified as disconnected MCP connections, while disconnected MCP bindings still fail.
        let mut mixed_bindings = frozen_bindings.clone();
        mixed_bindings.insert(
            "mcp__demo__ping".into(),
            Some("mcp:demo:00000000-0000-0000-0000-000000000001".into()),
        );
        let mcp_catalog = crate::mcp::Catalog {
            revision: None,
            client_mcp: None,
            live_bindings: Vec::new(),
            live_servers: Arc::new(BTreeMap::new()),
            _parent: None,
            _layer_owner: None,
            tools: catalog.clone(),
            definitions: Arc::new(defs.clone()),
            bindings: Arc::new(mixed_bindings),
        };
        assert_eq!(
            mcp_catalog.unavailable_selected_binding(["ArtifactCreate"]),
            None,
            "ToolProvider frozen binding must not trigger MCP unavailability"
        );
        assert_eq!(
            mcp_catalog.unavailable_selected_binding(["ArtifactCreate", "mcp__demo__ping"]),
            Some("mcp__demo__ping"),
            "disconnected MCP binding must still be detected as unavailable"
        );

        let ok_out = dispatch_call(
            req,
            registry.bindings[0].provider_index,
            CallToolInput {
                name: "ArtifactCreate".into(),
                arguments: json!({"title": "demo"}),
                session_id: "session-42".into(),
                workspace_path: Some("/tmp/ws".into()),
            },
            op,
        )
        .await
        .unwrap()
        .into_durable("call-1", std::time::SystemTime::now(), &execution)
        .unwrap();
        let expected_ok_content = json!({
            "tool": "ArtifactCreate",
            "session": "session-42",
            "workspace": "/tmp/ws",
            "args": {"title": "demo"},
            "sandbox": "Disabled",
        });
        assert!(!ok_out.is_error);
        let ToolOutput::Operation(ok_reply) = ok_out.output else {
            panic!("expected Operation output");
        };
        assert_eq!(ok_reply.reference.operation, op);
        assert_eq!(
            ok_out.projection,
            DurableToolProjection::Json {
                value: expected_ok_content.clone(),
            }
        );
        // Code Mode live & replay delivery unwraps content directly (never {content, isError}).
        assert_eq!(
            super::super::driver_cells::operation_output(*ok_reply)
                .unwrap()
                .into_code_value()
                .unwrap(),
            expected_ok_content
        );

        let err_op = Uuid::new_v4();
        let err_req = services
            .request(
                maka_capabilities::call::Identity::Agent {
                    execution: execution.clone(),
                    operation_id: Some("op-2".into()),
                },
                CancellationToken::new(),
            )
            .unwrap();
        let err_out = dispatch_call(
            err_req,
            registry.bindings[0].provider_index,
            CallToolInput {
                name: "ArtifactCreate".into(),
                arguments: json!({"fail": true}),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            err_op,
        )
        .await
        .unwrap()
        .into_durable("call-2", std::time::SystemTime::now(), &execution)
        .unwrap();
        assert!(err_out.is_error);
        let ToolOutput::Operation(err_reply) = err_out.output else {
            panic!("expected Operation output");
        };
        assert_eq!(err_reply.reference.operation, err_op);
        assert_eq!(
            err_out.projection,
            DurableToolProjection::Text {
                text: "artifact rejected".into(),
            }
        );
        // Code Mode live & replay delivery rejects into catch when provider sets isError: true.
        assert!(matches!(
            super::super::driver_cells::operation_output(*err_reply),
            Err(ToolError::Failed(msg)) if msg == "artifact rejected"
        ));
    }
}
