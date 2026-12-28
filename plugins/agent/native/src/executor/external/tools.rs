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

//! Request-scoped MCP authority delegates actual effects to the Agent owner.
use super::*;
use maka_agent_facts::{
    durable::{ExecutionIdentity, ExternalTaskId},
    execution::CodeLanguage,
    tool_call::{ToolCallIdentity, ToolOrigin},
    tool_output::{DurableToolProjection, ReturnedToolResult, ToolOutput},
    tools::{ToolCallContext, ToolDefinition, ToolError},
};
use maka_model::prompt::{ContentPart, FileData};
use maka_plugin_core::{operation::OperationResult, work::WorkCustody};
use maka_tools::ToolCatalog;

/// The native owner owns canonical preparation, current access, one original T1,
/// execution custody and the full immutable return/receipt/cleanup observations.
pub(crate) trait HostEffects: Send + Sync {
    fn invoke(
        &self,
        catalog: ToolCatalog,
        context: ToolCallContext,
        definition: ToolDefinition,
        input: Value,
        cancellation: CancellationToken,
    ) -> BoxFuture<'static, Result<ReturnedToolResult, ToolError>>;

    fn finish_signal(&self) -> CancellationToken;

    fn content<'a>(
        &'a self,
        returned: &'a ReturnedToolResult,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<ContentPart>, String>>;
}

#[derive(Clone)]
pub(crate) struct HostTools {
    pub availability: maka_tools::availability::Availability,
    pub code_language: CodeLanguage,
    pub effects: Arc<dyn HostEffects>,
}

pub(crate) struct Tools {
    tools: Option<BoundTools>,
    execution: ExecutionIdentity,
    custody: Arc<dyn WorkCustody>,
    task: ExternalTaskId,
    source: maka_agent_facts::executor::Binding,
}

struct BoundTools {
    catalog: ToolCatalog,
    definitions: Vec<ToolDefinition>,
    effects: Arc<dyn HostEffects>,
}

pub(crate) type RemoteToolInvoker = Arc<
    dyn Fn(String, Value, CancellationToken) -> BoxFuture<'static, (Value, Option<Error>)>
        + Send
        + Sync,
>;

pub(crate) struct RemoteToolProxy {
    pub definitions: Vec<Value>,
    pub finish: CancellationToken,
    pub invoke: RemoteToolInvoker,
}

pub(crate) enum ToolBackend {
    Local(Box<Tools>),
    Remote(RemoteToolProxy),
}

impl ToolBackend {
    pub fn finish_signal(&self) -> CancellationToken {
        match self {
            Self::Local(tools) => tools.finish_signal(),
            Self::Remote(proxy) => proxy.finish.clone(),
        }
    }

    pub fn definitions(&self) -> Vec<Value> {
        match self {
            Self::Local(tools) => tools.definitions(),
            Self::Remote(proxy) => proxy.definitions.clone(),
        }
    }

    pub fn invoke(
        &self,
        name: String,
        input: Value,
        cancellation: CancellationToken,
    ) -> BoxFuture<'static, (Value, Option<Error>)> {
        match self {
            Self::Local(tools) => tools.invoke(name, input, cancellation),
            Self::Remote(proxy) => (proxy.invoke)(name, input, cancellation),
        }
    }
}

impl Tools {
    pub async fn bind(
        tools: Option<HostTools>,
        request: &Request,
        custody: Arc<dyn WorkCustody>,
        owner: &External,
        cancellation: CancellationToken,
    ) -> Result<Self, Error> {
        Self::bind_with_source(
            tools,
            request,
            custody,
            owner.source_identity(),
            cancellation,
        )
        .await
    }

    pub async fn bind_with_source(
        tools: Option<HostTools>,
        request: &Request,
        custody: Arc<dyn WorkCustody>,
        source: maka_agent_facts::executor::Binding,
        cancellation: CancellationToken,
    ) -> Result<Self, Error> {
        let tools = if let Some(tools) = tools {
            let bound = tools
                .availability
                .capture(
                    None,
                    request.execution.clone(),
                    Some(custody.clone()),
                    request.cwd.clone(),
                    cancellation,
                )
                .await
                .map_err(|error| Error::Provider(error.to_string()))?;
            let catalog = bound.all();
            let mut definitions =
                maka_tools::CodeCells::cell_definitions_for(&bound, tools.code_language);
            definitions.extend(catalog.direct_only().definitions().cloned());
            Some(BoundTools {
                catalog,
                definitions,
                effects: tools.effects,
            })
        } else {
            None
        };
        Ok(Self {
            tools,
            execution: request.execution.clone(),
            custody,
            task: request.task_id,
            source,
        })
    }

    pub fn has_tool(&self, name: &str) -> bool {
        self.tools
            .as_ref()
            .is_some_and(|tools| tools.catalog.contains(name))
    }

    pub fn finish_signal(&self) -> CancellationToken {
        self.tools
            .as_ref()
            .map_or_else(CancellationToken::new, |tools| {
                tools.effects.finish_signal()
            })
    }

    pub fn definitions(&self) -> Vec<Value> {
        self.tools.iter().flat_map(|tools| &tools.definitions).map(|tool| serde_json::json!({
            "name":tool.name, "description":tool.description, "inputSchema":tool.input_schema,
        })).collect()
    }

    pub fn invoke(
        &self,
        name: String,
        input: Value,
        cancellation: CancellationToken,
    ) -> BoxFuture<'static, (Value, Option<Error>)> {
        let Some(tools) = &self.tools else {
            return Box::pin(async {
                (
                    mcp_error(
                        serde_json::json!({"message":"Host tools are unavailable for this execution"}),
                    ),
                    None,
                )
            });
        };
        let Some(definition) = tools.definitions.iter().find(|tool| tool.name == name) else {
            return Box::pin(async {
                (
                    mcp_error(serde_json::json!({"message":"Unknown Maka tool"})),
                    None,
                )
            });
        };
        let definition = definition.clone();
        let operation = Uuid::new_v4();
        let operation_id = format!("external:{}:{operation}", self.task);
        let context = ToolCallContext {
            execution: self.execution.clone(),
            operation_id: operation_id.clone(),
            call: ToolCallIdentity {
                tool_call_id: operation_id.clone(),
                origin: ToolOrigin::External {
                    task: self.task,
                    operation,
                    package_id: self.source.package_id.clone(),
                    entry_id: self.source.entry_id.clone(),
                    activation: self.source.activation.clone(),
                },
            },
            custody: Some(self.custody.clone()),
        };
        let effects = tools.effects.clone();
        let catalog = tools.catalog.clone();
        Box::pin(async move {
            let result = effects
                .invoke(catalog, context, definition, input, cancellation.clone())
                .await;
            match result {
                Ok(returned) => {
                    if let ToolOutput::Operation(reply) = &returned.output {
                        let failure = match &reply.receipt {
                            Receipt::Recorded {
                                cleanup:
                                    OperationCleanup::Unconfirmed | OperationCleanup::Failed { .. },
                                ..
                            } => Some((
                                "Original Host operation cleanup is unconfirmed".to_owned(),
                                Some(Error::CleanupUnconfirmed),
                            )),
                            Receipt::Recorded {
                                outcome:
                                    OperationOutcome::Returned {
                                        result: OperationResult::Failure { diagnostic },
                                    },
                                ..
                            } => Some((diagnostic.clone(), None)),
                            Receipt::Recorded {
                                outcome: OperationOutcome::NotExecuted { .. },
                                ..
                            } => Some((
                                "Operation was prevented before handler execution".into(),
                                None,
                            )),
                            Receipt::Recorded {
                                outcome:
                                    OperationOutcome::Returned {
                                        result: OperationResult::Success { .. },
                                    },
                                cleanup: OperationCleanup::Confirmed,
                            } => None,
                            Receipt::Recorded {
                                outcome: OperationOutcome::Unknown { diagnostic },
                                cleanup: OperationCleanup::Confirmed,
                            } => Some((
                                maka_agent_facts::tool_output::ended_unknown_message(diagnostic),
                                None,
                            )),
                            Receipt::Recorded {
                                outcome: OperationOutcome::Unresolved,
                                ..
                            }
                            | Receipt::NotRecorded
                            | Receipt::Unavailable { .. } => Some((
                                "Original Host operation outcome is unknown".into(),
                                Some(Error::Unknown),
                            )),
                        };
                        if let Some((message, fatal)) = failure {
                            return (
                                mcp_error(
                                    serde_json::json!({"message":message,"operationId":operation_id,"observation":reply}),
                                ),
                                fatal,
                            );
                        }
                    }
                    let is_error = returned.is_error
                        || matches!(&returned.projection, DurableToolProjection::Failure);
                    if let DurableToolProjection::Text { text } = &returned.projection {
                        return (
                            mcp_content(vec![ContentPart::text(text)], is_error).await,
                            None,
                        );
                    }
                    if matches!(&returned.projection, DurableToolProjection::Content { .. }) {
                        return match effects.content(&returned, &cancellation).await {
                            Ok(parts) => (mcp_content(parts, is_error).await, None),
                            Err(message) => (
                                mcp_error(serde_json::json!({
                                    "message": message,
                                    "operationId": operation_id,
                                })),
                                None,
                            ),
                        };
                    }
                    match maka_agent_facts::archive::encode_projection(&returned.projection)
                        .map_err(str::to_owned)
                        .and_then(|bytes| {
                            serde_json::from_slice::<Value>(&bytes)
                                .map_err(|error| error.to_string())
                        }) {
                        Ok(value) => (mcp(value, is_error), None),
                        Err(message) => (
                            mcp_error(
                                serde_json::json!({"message":message,"operationId":operation_id}),
                            ),
                            Some(Error::Unknown),
                        ),
                    }
                }
                Err(error) => map_tool_error(&operation_id, error),
            }
        })
    }
}

fn mcp(value: Value, error: bool) -> Value {
    tool_result(
        vec![serde_json::json!({"type":"text","text":value.to_string()})],
        error,
    )
}

const MAX_MCP_INLINE_MEDIA_BYTES: u64 = 16 * 1024 * 1024;

async fn mcp_content(parts: Vec<ContentPart>, mut error: bool) -> Value {
    let mut content = Vec::with_capacity(parts.len());
    for part in parts {
        match part {
            ContentPart::Text { text, .. } => {
                content.push(serde_json::json!({"type": "text", "text": text}));
            }
            ContentPart::File {
                data, media_type, ..
            } => {
                enum InlineMedia {
                    Ready(String),
                    TooLarge(u64),
                    ReadFailed(String),
                }
                let loaded = match data {
                    FileData::Data(data) => InlineMedia::Ready(data),
                    FileData::Source(source) => {
                        let len = source.bytes();
                        if len > MAX_MCP_INLINE_MEDIA_BYTES {
                            InlineMedia::TooLarge(len)
                        } else {
                            match source.read_base64().await {
                                Ok(encoded) => InlineMedia::Ready(encoded),
                                Err(err) => InlineMedia::ReadFailed(err.to_string()),
                            }
                        }
                    }
                };
                let b64 = match loaded {
                    InlineMedia::Ready(b64) => b64,
                    InlineMedia::TooLarge(bytes_len) => {
                        content.push(serde_json::json!({
                            "type": "text",
                            "text": format!("Media ({media_type}, {bytes_len} bytes) exceeds inline MCP limit; read directly from local file if available.")
                        }));
                        continue;
                    }
                    InlineMedia::ReadFailed(reason) => {
                        error = true;
                        content.push(serde_json::json!({
                            "type": "text",
                            "text": format!("Failed to read media ({media_type}): {reason}")
                        }));
                        continue;
                    }
                };
                if media_type.starts_with("image/") {
                    content.push(
                        serde_json::json!({"type": "image", "data": b64, "mimeType": media_type}),
                    );
                } else if media_type.starts_with("audio/") {
                    content.push(
                        serde_json::json!({"type": "audio", "data": b64, "mimeType": media_type}),
                    );
                } else {
                    content.push(serde_json::json!({
                        "type": "resource",
                        "resource": {
                            "uri": "maka://media/tool-result",
                            "mimeType": media_type,
                            "blob": b64
                        }
                    }));
                }
            }
        }
    }
    tool_result(content, error)
}

fn tool_result(content: Vec<Value>, error: bool) -> Value {
    let mut result = serde_json::json!({"content": content});
    if error {
        result["isError"] = true.into();
    }
    result
}
fn map_tool_error(operation_id: &str, error: ToolError) -> (Value, Option<Error>) {
    let ended_unknown = match &error {
        ToolError::OperationUnknown { observation, .. } => {
            maka_agent_facts::tool_output::ended_unknown_diagnostic(observation)
        }
        _ => None,
    };
    let fatal = if ended_unknown.is_some() {
        None
    } else {
        match &error {
            ToolError::OperationUnknown { .. } | ToolError::OutcomeUnknown(_) => {
                Some(Error::Unknown)
            }
            ToolError::CleanupUnconfirmed(_) | ToolError::OperationCleanupUnconfirmed { .. } => {
                Some(Error::CleanupUnconfirmed)
            }
            ToolError::Persistence(message) => Some(Error::Persistence(message.clone())),
            _ => None,
        }
    };
    let observation = match &error {
        ToolError::OperationUnknown { observation, .. }
        | ToolError::OperationCleanupUnconfirmed { observation, .. } => {
            Some(serde_json::to_value(observation).expect("operation receipt is JSON"))
        }
        _ => None,
    };
    let message = match ended_unknown {
        Some(diagnostic) => maka_agent_facts::tool_output::ended_unknown_message(diagnostic),
        None => error.to_string(),
    };
    (
        mcp_error(serde_json::json!({
            "message": message,
            "operationId": operation_id,
            "observation": observation,
        })),
        fatal,
    )
}

fn mcp_error(value: Value) -> Value {
    mcp(value, true)
}

#[cfg(test)]
pub(super) fn with_nested_read() -> Tools {
    use maka_tools::{
        ToolHandler, ToolNesting, ToolRegistration, ToolSemantics,
        availability::{Availability, LoadedTools},
    };

    struct CatalogOnly;
    impl WorkCustody for CatalogOnly {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }
    impl HostEffects for CatalogOnly {
        fn finish_signal(&self) -> CancellationToken {
            CancellationToken::new()
        }
        fn invoke(
            &self,
            _: ToolCatalog,
            _: ToolCallContext,
            _: ToolDefinition,
            _: Value,
            _: CancellationToken,
        ) -> BoxFuture<'static, Result<ReturnedToolResult, ToolError>> {
            unreachable!()
        }
        fn content<'a>(
            &'a self,
            _: &'a ReturnedToolResult,
            _: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<Vec<ContentPart>, String>> {
            unreachable!()
        }
    }
    let catalog = ToolCatalog::new([ToolRegistration {
        definition: ToolDefinition {
            name: "Read".into(),
            description: "Read a resource".into(),
            input_schema: serde_json::json!({"type": "object", "properties": {}}),
            output_schema: None,
            provider: None,
            freeform: None,
        },
        nesting: ToolNesting::Nestable,
        semantics: ToolSemantics::Parallel,
        handler: ToolHandler::Declaration("Read".into()),
    }])
    .unwrap();
    let bound = Availability::new(catalog, LoadedTools::temporary().unwrap());
    Tools {
        tools: Some(BoundTools {
            catalog: bound.all(),
            definitions: maka_tools::CodeCells::cell_definitions_for(
                &bound,
                CodeLanguage::JavaScript,
            ),
            effects: Arc::new(CatalogOnly),
        }),
        execution: ExecutionIdentity {
            session_id: "test-session".into(),
            turn_id: "test-turn".into(),
            run_id: maka_agent_facts::durable::RunId::new(),
        },
        custody: Arc::new(CatalogOnly),
        task: ExternalTaskId::new(),
        source: maka_agent_facts::executor::Binding {
            executor_id: "external".to_owned().try_into().unwrap(),
            package_id: "test".into(),
            entry_id: "external".into(),
            activation: "1".into(),
        },
    }
}
