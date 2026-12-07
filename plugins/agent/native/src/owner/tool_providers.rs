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
    capability::ContentBlock,
    tool_call::ToolRejection,
    tool_output::{DurableToolProjection, ToolContent, ToolOutput, ToolSuccess},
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
                    Ok(out) if !out.images.is_empty() => {
                        let mut parts = Vec::with_capacity(out.images.len() + 1);
                        match &out.content {
                            Value::Null => {}
                            Value::String(text) if text.is_empty() => {}
                            Value::String(text) => parts.push(ToolContent::Text(text.clone())),
                            other => parts.push(ToolContent::Text(other.to_string())),
                        }
                        for image in out.images {
                            parts.push(ToolContent::Media {
                                content: ContentBlock::Image {
                                    data: image.data,
                                    mime_type: image.mime_type,
                                },
                                detail: image.detail,
                            });
                        }
                        Ok(ToolSuccess::content(raw, parts))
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
                semantics: if tool.parallel {
                    ToolSemantics::Parallel
                } else {
                    ToolSemantics::ExclusiveStep
                },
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
    use base64::Engine as _;
    use maka_agent_api::tool_provider::{
        CallToolInput, CallToolOutput, ListToolsOutput, ProvidedTool, ToolImageOutput, contract,
    };
    use maka_agent_facts::durable::{ExecutionIdentity, RunId};
    use maka_agent_facts::tool_output::{ImageDetail, ProjectionPart};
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

    struct HealthyProvider {
        parallel_barrier: Arc<tokio::sync::Barrier>,
        both_in_flight: Arc<tokio::sync::Notify>,
        release_sibling: Arc<tokio::sync::Notify>,
    }
    impl Handler for HealthyProvider {
        fn call(
            &self,
            method: String,
            input: Value,
            context: maka_host_runtime::application::Context,
        ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
            let barrier = self.parallel_barrier.clone();
            let both_in_flight = self.both_in_flight.clone();
            let release_sibling = self.release_sibling.clone();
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
                                    parallel: false,
                                    presentation: None,
                                },
                                ProvidedTool {
                                    name: "exec".into(),
                                    description: "reserved code mode name".into(),
                                    input_schema: json!({"type": "object"}),
                                    nestable: true,
                                    parallel: false,
                                    presentation: None,
                                },
                                ProvidedTool {
                                    name: "BadSchemaTool".into(),
                                    description: "broken schema".into(),
                                    input_schema: json!({"type": 12345}),
                                    nestable: true,
                                    parallel: false,
                                    presentation: None,
                                },
                                ProvidedTool {
                                    name: "BadPresentationTool".into(),
                                    description: "invalid presentation key".into(),
                                    input_schema: json!({"type": "object"}),
                                    nestable: true,
                                    parallel: false,
                                    presentation: Some("invalid presentation key".into()),
                                },
                                ProvidedTool {
                                    name: "ArtifactCreate".into(),
                                    description: "create artifact".into(),
                                    input_schema: json!({"type": "object"}),
                                    nestable: true,
                                    parallel: false,
                                    presentation: Some(
                                        "openartifacts.open-artifacts@1/ArtifactCreate".into(),
                                    ),
                                },
                                ProvidedTool {
                                    name: "ArtifactPreview".into(),
                                    description: "inspect artifact snapshot".into(),
                                    input_schema: json!({"type": "object"}),
                                    nestable: true,
                                    parallel: true,
                                    presentation: None,
                                },
                            ],
                        })
                        .unwrap(),
                    )),
                    "callTool" => {
                        let req: CallToolInput = serde_json::from_value(input).unwrap();
                        if req
                            .arguments
                            .get("parallelBarrier")
                            .and_then(Value::as_bool)
                            == Some(true)
                        {
                            barrier.wait().await;
                            if req.arguments.get("waitForCancel").and_then(Value::as_bool)
                                == Some(true)
                            {
                                both_in_flight.notify_one();
                                context.scope().cancellation.cancelled().await;
                                return Err(HandlerError::from("cancelled"));
                            }
                            // Stay in-flight until the test explicitly releases us after cancelling A.
                            release_sibling.notified().await;
                            return Ok(HandlerValue::Json(
                                serde_json::to_value(CallToolOutput {
                                    content: json!({ "parallelOk": req.arguments["id"] }),
                                    is_error: false,
                                    images: Vec::new(),
                                })
                                .unwrap(),
                            ));
                        }
                        if req.arguments.get("fail").and_then(Value::as_bool) == Some(true) {
                            return Ok(HandlerValue::Json(
                                serde_json::to_value(CallToolOutput {
                                    content: json!("artifact rejected"),
                                    is_error: true,
                                    images: Vec::new(),
                                })
                                .unwrap(),
                            ));
                        }
                        if req.arguments.get("withImage").and_then(Value::as_bool) == Some(true) {
                            // Valid 1x1 transparent PNG.
                            const ONE_BY_ONE_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";
                            // First 16 bytes of the real PNG (valid 8-byte signature, truncated before IHDR width/height).
                            const TRUNCATED_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUg==";
                            // Canonical base64 for "not a png" (valid base64, invalid PNG bytes).
                            const NON_IMAGE_BYTES_B64: &str = "bm90IGEgcG5n";
                            let (data, mime_type) = if req
                                .arguments
                                .get("corruptImage")
                                .and_then(Value::as_bool)
                                == Some(true)
                            {
                                ("not-valid-base64!!!".into(), "image/png".into())
                            } else if req.arguments.get("truncatedPng").and_then(Value::as_bool)
                                == Some(true)
                            {
                                (TRUNCATED_PNG_B64.into(), "image/png".into())
                            } else if req.arguments.get("truncatedAvif").and_then(Value::as_bool)
                                == Some(true)
                            {
                                // 32-byte ftyp-only AVIF container with valid avif brand but no image dimensions.
                                let truncated_avif =
                                    b"\x00\x00\x00\x20ftypavif\x00\x00\x00\x00avifmif1miafMA1B";
                                (
                                    base64::engine::general_purpose::STANDARD
                                        .encode(truncated_avif),
                                    "image/avif".into(),
                                )
                            } else if req.arguments.get("validAvif").and_then(Value::as_bool)
                                == Some(true)
                            {
                                // Minimal AVIF container: ftyp(avif) + meta/iprp/ipco/ispe(1x1).
                                let mut avif = Vec::new();
                                avif.extend_from_slice(
                                    b"\x00\x00\x00\x18ftypavif\x00\x00\x00\x00avifmif1",
                                );
                                avif.extend_from_slice(b"\x00\x00\x00\x30meta\x00\x00\x00\x00");
                                avif.extend_from_slice(b"\x00\x00\x00\x24iprp");
                                avif.extend_from_slice(b"\x00\x00\x00\x1cipco");
                                avif.extend_from_slice(b"\x00\x00\x00\x14ispe\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x01");
                                (
                                    base64::engine::general_purpose::STANDARD.encode(&avif),
                                    "image/avif".into(),
                                )
                            } else if req.arguments.get("nonAvifHeif").and_then(Value::as_bool)
                                == Some(true)
                            {
                                // Valid 1x1 HEIF container without avif/avis brand must be rejected for image/avif.
                                let mut heif = Vec::new();
                                heif.extend_from_slice(
                                    b"\x00\x00\x00\x18ftypmif1\x00\x00\x00\x00mif1heic",
                                );
                                heif.extend_from_slice(b"\x00\x00\x00\x30meta\x00\x00\x00\x00");
                                heif.extend_from_slice(b"\x00\x00\x00\x24iprp");
                                heif.extend_from_slice(b"\x00\x00\x00\x1cipco");
                                heif.extend_from_slice(b"\x00\x00\x00\x14ispe\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x01");
                                (
                                    base64::engine::general_purpose::STANDARD.encode(&heif),
                                    "image/avif".into(),
                                )
                            } else if req.arguments.get("nonImageBytes").and_then(Value::as_bool)
                                == Some(true)
                            {
                                (NON_IMAGE_BYTES_B64.into(), "image/png".into())
                            } else {
                                (ONE_BY_ONE_PNG_B64.into(), "image/png".into())
                            };
                            return Ok(HandlerValue::Json(
                                serde_json::to_value(CallToolOutput {
                                    content: json!("rendered preview"),
                                    is_error: false,
                                    images: vec![ToolImageOutput {
                                        data,
                                        mime_type,
                                        detail: Some(ImageDetail::High),
                                    }],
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
                                images: Vec::new(),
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

        let both_in_flight = Arc::new(tokio::sync::Notify::new());
        let both_in_flight_for_provider = both_in_flight.clone();
        let release_sibling = Arc::new(tokio::sync::Notify::new());
        let release_sibling_for_provider = release_sibling.clone();
        let mut native = NativeRegistry::default();
        native
            .insert(
                "test.provider.healthy".into(),
                Arc::new(move |_, _| {
                    let both_in_flight = both_in_flight_for_provider.clone();
                    let release_sibling = release_sibling_for_provider.clone();
                    Box::pin(async move {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "tools".into(),
                                Published {
                                    contract: contract(),
                                    value: Arc::new(HealthyProvider {
                                        parallel_barrier: Arc::new(tokio::sync::Barrier::new(2)),
                                        both_in_flight: both_in_flight.clone(),
                                        release_sibling: release_sibling.clone(),
                                    })
                                        as Arc<dyn Handler>,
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

        assert_eq!(defs.len(), 2);
        assert_eq!(defs[0].name, "ArtifactCreate");
        assert_eq!(defs[1].name, "ArtifactPreview");
        assert!(catalog.as_catalog().contains("ArtifactCreate"));
        assert!(catalog.as_catalog().contains("ArtifactPreview"));
        assert_eq!(
            catalog.as_catalog().semantics("ArtifactCreate"),
            Ok(ToolSemantics::ExclusiveStep)
        );
        assert_eq!(
            catalog.as_catalog().semantics("ArtifactPreview"),
            Ok(ToolSemantics::Parallel)
        );
        assert!(!catalog.as_catalog().contains("BadSchemaTool"));
        assert!(!catalog.as_catalog().contains("BadPresentationTool"));
        assert!(!catalog.as_catalog().contains("exec"));
        assert_eq!(registry.bindings.len(), 2);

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
        let ok_stored = maka_agent_facts::tool_output::OperationProjection::record(
            &ok_reply,
            ok_out.projection.clone(),
        )
        .unwrap();
        assert_eq!(
            super::super::driver_cells::operation_output(
                *ok_reply,
                Some(super::super::driver_cells::OperationImageProjection::Stored(ok_stored)),
            )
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
        let err_stored = maka_agent_facts::tool_output::OperationProjection::record(
            &err_reply,
            err_out.projection.clone(),
        )
        .unwrap();
        assert!(matches!(
            super::super::driver_cells::operation_output(
                *err_reply,
                Some(super::super::driver_cells::OperationImageProjection::Stored(err_stored)),
            ),
            Err(ToolError::Failed(msg)) if msg == "artifact rejected"
        ));

        // Image output projects to durable Content + Artifact with ImageDetail and
        // materializes as MCP image blocks in Code Mode.
        let img_op = Uuid::new_v4();
        let img_req = services
            .request(
                maka_capabilities::call::Identity::Agent {
                    execution: execution.clone(),
                    operation_id: Some("op-3".into()),
                },
                CancellationToken::new(),
            )
            .unwrap();
        let img_out = dispatch_call(
            img_req,
            registry.bindings[1].provider_index,
            CallToolInput {
                name: "ArtifactPreview".into(),
                arguments: json!({ "withImage": true }),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            img_op,
        )
        .await
        .unwrap()
        .into_durable("call-3", std::time::SystemTime::now(), &execution)
        .unwrap();
        assert!(!img_out.is_error);
        assert_eq!(img_out.artifacts.len(), 1);
        assert_eq!(
            img_out.artifacts[0].artifact().mime_type.as_deref(),
            Some("image/png")
        );
        let DurableToolProjection::Content { parts } = &img_out.projection else {
            panic!(
                "expected Content projection for image output, got {:?}",
                img_out.projection
            );
        };
        assert_eq!(parts.len(), 2);
        assert_eq!(
            parts[0],
            ProjectionPart::Text {
                text: "rendered preview".into()
            }
        );
        let ProjectionPart::Artifact { image } = &parts[1] else {
            panic!("expected Artifact part, got {:?}", parts[1]);
        };
        assert_eq!(image.mime_type, "image/png");
        assert_eq!(image.detail, Some(ImageDetail::High));

        let ToolOutput::Operation(img_reply) = img_out.output else {
            panic!("expected Operation output");
        };
        let img_stored = maka_agent_facts::tool_output::OperationProjection::record(
            &img_reply,
            img_out.projection.clone(),
        )
        .unwrap();
        let code_img = super::super::driver_cells::operation_output(
            *img_reply,
            Some(super::super::driver_cells::OperationImageProjection::Stored(img_stored)),
        )
        .unwrap()
        .into_code_value()
        .unwrap();
        assert_eq!(
            code_img["content"][0],
            json!({ "type": "text", "text": "rendered preview" })
        );
        assert_eq!(code_img["content"][1]["kind"], json!("image"));
        assert_eq!(code_img["content"][1]["mimeType"], json!("image/png"));
        assert_eq!(code_img["content"][1]["detail"], json!("high"));
        assert_eq!(code_img["content"][1]["ref"]["kind"], json!("session_file"));
        assert!(
            code_img["content"][1].get("data").is_none(),
            "Code Mode must deliver lightweight artifact ref instead of raw base64"
        );

        // Corrupt base64 degrades to Failure and rejects in Code Mode instead of poisoning the Cell.
        let bad_img_op = Uuid::new_v4();
        let bad_img_req = services
            .request(
                maka_capabilities::call::Identity::Agent {
                    execution: execution.clone(),
                    operation_id: Some("op-4".into()),
                },
                CancellationToken::new(),
            )
            .unwrap();
        let bad_img_out = dispatch_call(
            bad_img_req,
            registry.bindings[1].provider_index,
            CallToolInput {
                name: "ArtifactPreview".into(),
                arguments: json!({ "withImage": true, "corruptImage": true }),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            bad_img_op,
        )
        .await
        .unwrap()
        .into_durable("call-4", std::time::SystemTime::now(), &execution)
        .unwrap();
        assert_eq!(bad_img_out.projection, DurableToolProjection::Failure);
        assert!(bad_img_out.artifacts.is_empty());
        let ToolOutput::Operation(bad_img_reply) = bad_img_out.output else {
            panic!("expected Operation output");
        };
        let bad_stored = maka_agent_facts::tool_output::OperationProjection::record(
            &bad_img_reply,
            bad_img_out.projection.clone(),
        )
        .unwrap();
        assert!(matches!(
            super::super::driver_cells::operation_output(
                *bad_img_reply,
                Some(super::super::driver_cells::OperationImageProjection::Stored(bad_stored)),
            ),
            Err(ToolError::Failed(_))
        ));

        // Canonical base64 wrapping non-image bytes must fail magic-byte validation too.
        let fake_img_op = Uuid::new_v4();
        let fake_img_req = services
            .request(
                maka_capabilities::call::Identity::Agent {
                    execution: execution.clone(),
                    operation_id: Some("op-5".into()),
                },
                CancellationToken::new(),
            )
            .unwrap();
        let fake_img_out = dispatch_call(
            fake_img_req,
            registry.bindings[1].provider_index,
            CallToolInput {
                name: "ArtifactPreview".into(),
                arguments: json!({ "withImage": true, "nonImageBytes": true }),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            fake_img_op,
        )
        .await
        .unwrap()
        .into_durable("call-5", std::time::SystemTime::now(), &execution)
        .unwrap();
        assert_eq!(fake_img_out.projection, DurableToolProjection::Failure);
        assert!(fake_img_out.artifacts.is_empty());
        let ToolOutput::Operation(fake_img_reply) = fake_img_out.output else {
            panic!("expected Operation output");
        };
        let fake_stored = maka_agent_facts::tool_output::OperationProjection::record(
            &fake_img_reply,
            fake_img_out.projection.clone(),
        )
        .unwrap();
        assert!(matches!(
            super::super::driver_cells::operation_output(
                *fake_img_reply,
                Some(super::super::driver_cells::OperationImageProjection::Stored(fake_stored)),
            ),
            Err(ToolError::Failed(_))
        ));

        // Truncated PNG (valid 8-byte PNG signature, truncated to 16 bytes before IHDR dimensions)
        // must fail header/dimension validation instead of producing a broken image artifact.
        let trunc_img_op = Uuid::new_v4();
        let trunc_img_req = services
            .request(
                maka_capabilities::call::Identity::Agent {
                    execution: execution.clone(),
                    operation_id: Some("op-6".into()),
                },
                CancellationToken::new(),
            )
            .unwrap();
        let trunc_img_out = dispatch_call(
            trunc_img_req,
            registry.bindings[1].provider_index,
            CallToolInput {
                name: "ArtifactPreview".into(),
                arguments: json!({ "withImage": true, "truncatedPng": true }),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            trunc_img_op,
        )
        .await
        .unwrap()
        .into_durable("call-6", std::time::SystemTime::now(), &execution)
        .unwrap();
        assert_eq!(trunc_img_out.projection, DurableToolProjection::Failure);
        assert!(trunc_img_out.artifacts.is_empty());
        let ToolOutput::Operation(trunc_img_reply) = trunc_img_out.output else {
            panic!("expected Operation output");
        };
        let trunc_stored = maka_agent_facts::tool_output::OperationProjection::record(
            &trunc_img_reply,
            trunc_img_out.projection.clone(),
        )
        .unwrap();
        assert!(matches!(
            super::super::driver_cells::operation_output(
                *trunc_img_reply,
                Some(super::super::driver_cells::OperationImageProjection::Stored(trunc_stored)),
            ),
            Err(ToolError::Failed(_))
        ));

        // Truncated ftyp-only AVIF (valid avif brand, zero image dimensions) must fail instead of
        // persisting an unrenderable image artifact.
        let trunc_avif_out = dispatch_call(
            services
                .request(
                    maka_capabilities::call::Identity::Agent {
                        execution: execution.clone(),
                        operation_id: Some("op-7".into()),
                    },
                    CancellationToken::new(),
                )
                .unwrap(),
            registry.bindings[1].provider_index,
            CallToolInput {
                name: "ArtifactPreview".into(),
                arguments: json!({ "withImage": true, "truncatedAvif": true }),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            Uuid::new_v4(),
        )
        .await
        .unwrap()
        .into_durable("call-7", std::time::SystemTime::now(), &execution)
        .unwrap();
        assert_eq!(trunc_avif_out.projection, DurableToolProjection::Failure);
        assert!(trunc_avif_out.artifacts.is_empty());

        // Non-AVIF HEIF (valid ispe 1x1 dimensions but only mif1/heic brands) must be rejected
        // when declared as image/avif.
        let non_avif_out = dispatch_call(
            services
                .request(
                    maka_capabilities::call::Identity::Agent {
                        execution: execution.clone(),
                        operation_id: Some("op-8".into()),
                    },
                    CancellationToken::new(),
                )
                .unwrap(),
            registry.bindings[1].provider_index,
            CallToolInput {
                name: "ArtifactPreview".into(),
                arguments: json!({ "withImage": true, "nonAvifHeif": true }),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            Uuid::new_v4(),
        )
        .await
        .unwrap()
        .into_durable("call-8", std::time::SystemTime::now(), &execution)
        .unwrap();
        assert_eq!(non_avif_out.projection, DurableToolProjection::Failure);
        assert!(non_avif_out.artifacts.is_empty());

        // Valid AVIF with avif brand and non-zero ispe dimensions must succeed.
        let valid_avif_out = dispatch_call(
            services
                .request(
                    maka_capabilities::call::Identity::Agent {
                        execution: execution.clone(),
                        operation_id: Some("op-9".into()),
                    },
                    CancellationToken::new(),
                )
                .unwrap(),
            registry.bindings[1].provider_index,
            CallToolInput {
                name: "ArtifactPreview".into(),
                arguments: json!({ "withImage": true, "validAvif": true }),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            Uuid::new_v4(),
        )
        .await
        .unwrap()
        .into_durable("call-9", std::time::SystemTime::now(), &execution)
        .unwrap();
        assert_eq!(valid_avif_out.artifacts.len(), 1);
        assert_eq!(
            valid_avif_out.artifacts[0].artifact().mime_type.as_deref(),
            Some("image/avif")
        );

        // Two concurrent calls to parallel ArtifactPreview overlap via a 2-party barrier.
        // Cancel A while B is still held inside the handler, verify A terminates, then release
        // B and verify B completes cleanly without cross-cancellation.
        let cancel_a = CancellationToken::new();
        let cancel_b = CancellationToken::new();
        let req_a = services
            .request(
                maka_capabilities::call::Identity::Agent {
                    execution: execution.clone(),
                    operation_id: Some("par-a".into()),
                },
                cancel_a.clone(),
            )
            .unwrap();
        let req_b = services
            .request(
                maka_capabilities::call::Identity::Agent {
                    execution: execution.clone(),
                    operation_id: Some("par-b".into()),
                },
                cancel_b.clone(),
            )
            .unwrap();
        let idx = registry.bindings[1].provider_index;
        let fut_a = tokio::spawn(dispatch_call(
            req_a,
            idx,
            CallToolInput {
                name: "ArtifactPreview".into(),
                arguments: json!({ "parallelBarrier": true, "waitForCancel": true, "id": "a" }),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            Uuid::new_v4(),
        ));
        let fut_b = tokio::spawn(dispatch_call(
            req_b,
            idx,
            CallToolInput {
                name: "ArtifactPreview".into(),
                arguments: json!({ "parallelBarrier": true, "waitForCancel": false, "id": "b" }),
                session_id: "session-42".into(),
                workspace_path: None,
            },
            Uuid::new_v4(),
        ));

        // Wait until both A and B have crossed the 2-party barrier concurrently,
        // then cancel A while B is still parked inside the handler behind release_sibling.
        tokio::time::timeout(Duration::from_secs(5), both_in_flight.notified())
            .await
            .expect("both parallel calls must enter handler concurrently");
        cancel_a.cancel();
        let res_a = tokio::time::timeout(Duration::from_secs(5), fut_a)
            .await
            .expect("cancelled call A must terminate while B is still in-flight")
            .unwrap()
            .unwrap()
            .into_durable("par-a", std::time::SystemTime::now(), &execution)
            .unwrap();
        assert!(res_a.is_error);

        // Now release B and verify it completes unaffected.
        release_sibling.notify_one();
        let res_b = tokio::time::timeout(Duration::from_secs(5), fut_b)
            .await
            .expect("sibling B must complete after A was cancelled")
            .unwrap()
            .unwrap()
            .into_durable("par-b", std::time::SystemTime::now(), &execution)
            .unwrap();
        assert!(!res_b.is_error);
        assert_eq!(
            res_b.projection,
            DurableToolProjection::Json {
                value: json!({ "parallelOk": "b" }),
            }
        );
    }
}
