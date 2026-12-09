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

impl Tools {
    pub async fn bind(
        tools: Option<HostTools>,
        request: &Request,
        custody: Arc<dyn WorkCustody>,
        owner: &External,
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
            source: owner.source_identity(),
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
                        return (mcp_content(vec![ContentPart::text(text)], is_error), None);
                    }
                    if matches!(&returned.projection, DurableToolProjection::Content { .. }) {
                        return match effects.content(&returned, &cancellation).await {
                            Ok(parts) => (mcp_content(parts, is_error), None),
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

fn mcp_content(parts: Vec<ContentPart>, error: bool) -> Value {
    let content = parts
        .into_iter()
        .map(|part| match part {
            ContentPart::Text { text, .. } => serde_json::json!({"type": "text", "text": text}),
            ContentPart::File {
                data: FileData::Data(data),
                media_type,
                ..
            } => {
                let kind = if media_type.starts_with("audio/") {
                    "audio"
                } else {
                    "image"
                };
                serde_json::json!({"type": kind, "data": data, "mimeType": media_type})
            }
        })
        .collect();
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
mod tests {
    use super::*;
    use maka_agent_facts::{
        durable::{ExecutionIdentity, ExternalTaskId, RunId},
        tools::{ToolHandler, ToolNesting, ToolSemantics},
    };
    use maka_tools::ToolRegistration;
    use serde_json::json;

    struct StubCustody;
    impl WorkCustody for StubCustody {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    struct StubEffects;
    impl HostEffects for StubEffects {
        fn invoke(
            &self,
            _catalog: ToolCatalog,
            _context: ToolCallContext,
            _definition: ToolDefinition,
            _input: Value,
            _cancellation: CancellationToken,
        ) -> BoxFuture<'static, Result<ReturnedToolResult, ToolError>> {
            unreachable!("invoke not called in capability selection tests")
        }

        fn finish_signal(&self) -> CancellationToken {
            CancellationToken::new()
        }

        fn content<'a>(
            &'a self,
            _returned: &'a ReturnedToolResult,
            _cancellation: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<Vec<ContentPart>, String>> {
            unreachable!("content not called in capability selection tests")
        }
    }

    fn tools_with(catalog: Option<ToolCatalog>) -> Tools {
        Tools {
            tools: catalog.map(|catalog| BoundTools {
                definitions: catalog.definitions().cloned().collect(),
                catalog,
                effects: Arc::new(StubEffects),
            }),
            execution: ExecutionIdentity {
                session_id: "session-test".into(),
                turn_id: "turn-test".into(),
                run_id: RunId::new(),
            },
            custody: Arc::new(StubCustody),
            task: ExternalTaskId::new(),
            source: maka_agent_facts::executor::Binding {
                executor_id: "external".to_owned().try_into().expect("executor id"),
                package_id: "maka.agent".into(),
                entry_id: "external".into(),
                activation: "test".into(),
            },
        }
    }

    fn catalog(names: &[&str]) -> ToolCatalog {
        let registrations = names.iter().map(|name| ToolRegistration {
            definition: ToolDefinition {
                provider: None,
                name: (*name).into(),
                description: format!("{name} tool"),
                input_schema: json!({"type": "object"}),
                output_schema: None,
                freeform: None,
            },
            nesting: ToolNesting::Nestable,
            semantics: ToolSemantics::Parallel,
            handler: ToolHandler::Declaration((*name).into()),
        });
        ToolCatalog::new(registrations).expect("test catalog")
    }

    #[test]
    fn tools_select_inline_for_bot_or_no_read_and_file_when_read_authorized() {
        let bot_tools = tools_with(Some(catalog(&[
            "ScheduledTask",
            "Recall",
            "SessionList",
            "SessionRead",
            "SessionSend",
        ])));
        assert!(!bot_tools.has_tool("Read"));
        assert!(bot_tools.has_tool("SessionRead"));
        assert_eq!(
            history::HistoryDelivery::for_tools(&bot_tools),
            history::HistoryDelivery::Inline {
                max_bytes: history::DEFAULT_INLINE_HISTORY_MAX_BYTES,
            }
        );

        let normal_tools = tools_with(Some(catalog(&["Read", "Edit", "Shell", "SessionRead"])));
        assert!(normal_tools.has_tool("Read"));
        assert_eq!(
            history::HistoryDelivery::for_tools(&normal_tools),
            history::HistoryDelivery::File
        );

        let unbound = tools_with(None);
        assert!(!unbound.has_tool("Read"));
        assert_eq!(
            history::HistoryDelivery::for_tools(&unbound),
            history::HistoryDelivery::Inline {
                max_bytes: history::DEFAULT_INLINE_HISTORY_MAX_BYTES,
            }
        );
    }

    #[test]
    fn discovery_catalog_with_read_still_selects_file_delivery() {
        let deferred_read_catalog = catalog(&["Read", "Edit", "Shell"]).with_discovery();
        let mut deferred_read_tools = tools_with(Some(deferred_read_catalog));
        if let Some(bound) = deferred_read_tools.tools.as_mut() {
            bound.definitions.clear();
        }
        assert!(deferred_read_tools.definitions().is_empty());
        assert!(deferred_read_tools.has_tool("Read"));
        assert_eq!(
            history::HistoryDelivery::for_tools(&deferred_read_tools),
            history::HistoryDelivery::File
        );

        let deferred_bot_catalog = catalog(&["SessionRead", "Recall"]).with_discovery();
        let deferred_bot_tools = tools_with(Some(deferred_bot_catalog));
        assert!(!deferred_bot_tools.has_tool("Read"));
        assert_eq!(
            history::HistoryDelivery::for_tools(&deferred_bot_tools),
            history::HistoryDelivery::Inline {
                max_bytes: history::DEFAULT_INLINE_HISTORY_MAX_BYTES,
            }
        );
    }
}
