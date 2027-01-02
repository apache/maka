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
use maka_plugin_core::{
    operation::{OperationReply, OperationResult},
    work::WorkCustody,
};
use maka_tools::ToolCatalog;

mod agy;

#[derive(Debug)]
pub(crate) enum HostToolReturn {
    Output {
        id: maka_agent_facts::durable::FactId,
        returned: ReturnedToolResult,
    },
    PersistedFailure {
        id: maka_agent_facts::durable::FactId,
        error: ToolError,
    },
}

impl HostToolReturn {
    pub(crate) fn failure_diagnostic(error: &ToolError) -> std::borrow::Cow<'_, str> {
        match error {
            ToolError::Failed(diagnostic) => std::borrow::Cow::Borrowed(diagnostic.as_str()),
            other => std::borrow::Cow::Owned(other.to_string()),
        }
    }
}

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
    ) -> BoxFuture<'static, Result<HostToolReturn, ToolError>>;

    fn finish_signal(&self) -> CancellationToken;

    fn content<'a>(
        &'a self,
        projection: &'a DurableToolProjection,
        is_error: bool,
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
    agy_has_read: Option<bool>,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolExposure {
    Direct,
    Nested,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RecallGuidanceSurface {
    pub recall: Option<ToolExposure>,
    pub note_read: Option<ToolExposure>,
    pub note_search: Option<ToolExposure>,
}

fn catalog_exposure(catalog: &ToolCatalog, name: &str) -> Option<ToolExposure> {
    if !catalog.contains(name) {
        return None;
    }
    if catalog.is_direct_only(name) {
        Some(ToolExposure::Direct)
    } else if catalog.nested().contains(name) {
        Some(ToolExposure::Nested)
    } else {
        None
    }
}

fn exec_declares_nested_tool(description: &str, name: &str) -> bool {
    let js_prefix = format!("{name}(");
    let py_prefix = format!("def {name}(");
    let py_async_prefix = format!("async def {name}(");
    for line in description.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with(&js_prefix)
            || trimmed.starts_with(&py_prefix)
            || trimmed.starts_with(&py_async_prefix)
        {
            return true;
        }
        if let Some((_, list)) =
            trimmed.split_once("Deferred tools callable via tools.<name>(input)")
            && let Some((_, names)) = list.split_once(':')
            && names.split(',').any(|entry| entry.trim() == name)
        {
            return true;
        }
    }
    false
}

fn remote_exposure(definitions: &[Value], name: &str) -> Option<ToolExposure> {
    if definitions
        .iter()
        .any(|def| def.get("name").and_then(Value::as_str) == Some(name))
    {
        return Some(ToolExposure::Direct);
    }
    let exec_desc = definitions
        .iter()
        .find(|def| def.get("name").and_then(Value::as_str) == Some("exec"))
        .and_then(|def| def.get("description"))
        .and_then(Value::as_str)?;
    exec_declares_nested_tool(exec_desc, name).then_some(ToolExposure::Nested)
}

pub(crate) enum ToolBackend {
    Local(Box<Tools>),
    Remote(RemoteToolProxy),
}

impl ToolBackend {
    pub(crate) fn recall_guidance_surface(&self) -> RecallGuidanceSurface {
        match self {
            Self::Local(tools) => tools.recall_guidance_surface(),
            Self::Remote(proxy) => RecallGuidanceSurface {
                recall: remote_exposure(&proxy.definitions, "Recall"),
                note_read: remote_exposure(&proxy.definitions, "NoteRead"),
                note_search: remote_exposure(&proxy.definitions, "NoteSearch"),
            },
        }
    }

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
                maka_tools::CodeCells::cell_definitions_for(&catalog, tools.code_language);
            definitions.extend(catalog.direct_only().definitions().cloned());
            let agy_has_read = (request.settings.runtime.as_deref()
                == Some(maka_agent_api::executor::NativeRuntime::Antigravity.as_str()))
            .then(|| catalog.contains("Read"));
            Some(BoundTools {
                catalog,
                definitions,
                effects: tools.effects,
                agy_has_read,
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

    pub(crate) fn recall_guidance_surface(&self) -> RecallGuidanceSurface {
        let Some(bound) = self.tools.as_ref() else {
            return RecallGuidanceSurface::default();
        };
        RecallGuidanceSurface {
            recall: catalog_exposure(&bound.catalog, "Recall"),
            note_read: catalog_exposure(&bound.catalog, "NoteRead"),
            note_search: catalog_exposure(&bound.catalog, "NoteSearch"),
        }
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
        let agy_has_read = tools.agy_has_read;
        Box::pin(async move {
            let result = effects
                .invoke(catalog, context, definition, input, cancellation.clone())
                .await;
            let (reply, fatal) = Self::render_host_return(
                effects.as_ref(),
                result,
                &cancellation,
                name,
                &operation_id,
                agy_has_read,
            )
            .await;
            if agy_has_read.is_some() && !agy::fits(&reply) {
                return (
                    mcp_error(serde_json::json!({
                        "message": "Host diagnostic exceeds the inline MCP budget",
                        "operationId": operation_id,
                    })),
                    fatal,
                );
            }
            (reply, fatal)
        })
    }

    async fn render_host_return(
        effects: &dyn HostEffects,
        result: Result<HostToolReturn, ToolError>,
        cancellation: &CancellationToken,
        name: String,
        operation_id: &str,
        agy_has_read: Option<bool>,
    ) -> (Value, Option<Error>) {
        match result {
            Ok(HostToolReturn::Output { id, mut returned }) => {
                let mut is_error = returned.is_error
                    || matches!(&returned.projection, DurableToolProjection::Failure);
                if let ToolOutput::Operation(reply) = &returned.output {
                    let failure = match &reply.receipt {
                        Receipt::Recorded {
                            cleanup: OperationCleanup::Confirmed,
                            outcome,
                        } => match outcome {
                            OperationOutcome::Returned {
                                result: OperationResult::Failure { diagnostic },
                            } => Some((diagnostic.as_str(), None)),
                            OperationOutcome::Returned {
                                result: OperationResult::Success { .. },
                            } => None,
                            OperationOutcome::NotExecuted { .. } => {
                                Some(("Operation was prevented before handler execution", None))
                            }
                            OperationOutcome::Unknown { diagnostic } => {
                                return (
                                    ended_unknown_reply(
                                        operation_id,
                                        diagnostic,
                                        reply,
                                        agy_has_read,
                                    ),
                                    None,
                                );
                            }
                            OperationOutcome::Unresolved => Some((
                                "Original Host operation outcome is unknown",
                                Some(Error::Unknown),
                            )),
                        },
                        Receipt::Recorded { .. } => Some((
                            "Original Host operation cleanup is unconfirmed",
                            Some(Error::CleanupUnconfirmed),
                        )),
                        _ => Some((
                            "Original Host operation outcome is unknown",
                            Some(Error::Unknown),
                        )),
                    };
                    if let Some((message, fatal)) = failure {
                        is_error = true;
                        if agy_has_read.is_none()
                            || fatal.is_some()
                            || message.len() <= agy::AGY_RESULT_BYTES
                        {
                            let error_reply = mcp_error(serde_json::json!({
                                "message": message, "operationId": operation_id, "observation": reply,
                            }));
                            if agy_has_read.is_none() || fatal.is_some() || agy::fits(&error_reply)
                            {
                                return (error_reply, fatal);
                            }
                        }
                    }
                }
                if let Some(has_read) = agy_has_read {
                    return agy::render(
                        effects,
                        returned,
                        cancellation,
                        id,
                        name,
                        is_error,
                        has_read,
                    )
                    .await;
                }
                let call_id = operation_id.to_owned();
                let budget = returned
                    .display_budget_chars
                    .unwrap_or(maka_agent_facts::read::MAX_PAGE_CHARS);
                let raw = returned.projection;
                returned.projection = match tokio::task::spawn_blocking(move || {
                    maka_agent_facts::archive::ArchivedPlaceholder::prepare_projection(
                        id.to_string(),
                        call_id,
                        name,
                        &raw,
                        budget,
                    )
                    .map(|archived| archived.unwrap_or(raw))
                })
                .await
                .map_err(|error| error.to_string())
                .and_then(|projection| projection.map_err(str::to_owned))
                {
                    Ok(projection) => projection,
                    Err(message) => {
                        return (
                            mcp_error(
                                serde_json::json!({"message": message, "operationId": operation_id}),
                            ),
                            Some(Error::Persistence(message)),
                        );
                    }
                };
                if let DurableToolProjection::Text { text } = &returned.projection {
                    return (
                        tool_result(
                            vec![serde_json::json!({"type": "text", "text": text})],
                            is_error,
                        ),
                        None,
                    );
                }
                if matches!(&returned.projection, DurableToolProjection::Content { .. }) {
                    return match effects
                        .content(&returned.projection, returned.is_error, cancellation)
                        .await
                    {
                        Ok(parts) => (mcp_content(parts, is_error).await, None),
                        Err(message) => (
                            mcp_error(
                                serde_json::json!({"message": message, "operationId": operation_id}),
                            ),
                            None,
                        ),
                    };
                }
                match maka_agent_facts::archive::encode_projection(&returned.projection)
                    .map_err(str::to_owned)
                    .and_then(|bytes| {
                        serde_json::from_slice(&bytes).map_err(|error| error.to_string())
                    }) {
                    Ok(value) => (mcp(value, is_error), None),
                    Err(message) => (
                        mcp_error(
                            serde_json::json!({"message": message,"operationId":operation_id}),
                        ),
                        Some(Error::Unknown),
                    ),
                }
            }
            Ok(HostToolReturn::PersistedFailure { id, error }) => {
                let Some(has_read) = agy_has_read else {
                    return map_tool_error(operation_id, &error, None);
                };
                if HostToolReturn::failure_diagnostic(&error).len() <= agy::AGY_RESULT_BYTES {
                    let (reply, fatal) = map_tool_error(operation_id, &error, None);
                    if agy::fits(&reply) {
                        return (reply, fatal);
                    }
                }
                agy::AgyProjection {
                    id,
                    name,
                    has_read,
                    display_limit: maka_agent_facts::read::MAX_PAGE_CHARS,
                    is_error: true,
                    projection: DurableToolProjection::Text {
                        text: match error {
                            ToolError::Failed(diagnostic) => diagnostic,
                            other => other.to_string(),
                        },
                    },
                    cell_status: None,
                    retained_blocks: Vec::new(),
                }
                .project()
                .await
            }
            Err(error) => map_tool_error(operation_id, &error, agy_has_read),
        }
    }
}

fn mcp(value: Value, error: bool) -> Value {
    tool_result(vec![text_block(value.to_string())], error)
}

const MAX_MCP_INLINE_MEDIA_BYTES: u64 = 16 * 1024 * 1024;

async fn mcp_content(parts: Vec<ContentPart>, mut error: bool) -> Value {
    let mut content = Vec::with_capacity(parts.len());
    for part in parts {
        let (block, read_failed) = mcp_content_part(part).await;
        error |= read_failed;
        content.push(block);
    }
    tool_result(content, error)
}

fn media_kind(mime: &str) -> Option<&str> {
    let (kind, _) = mime.split_once('/')?;
    matches!(kind, "image" | "audio").then_some(kind)
}

fn text_block(text: impl Into<Value>) -> Value {
    let text: Value = text.into();
    serde_json::json!({"type": "text", "text": text})
}

async fn mcp_content_part(part: ContentPart) -> (Value, bool) {
    let (data, media_type) = match part {
        ContentPart::Text { text, .. } => return (text_block(text), false),
        ContentPart::File {
            data, media_type, ..
        } => (data, media_type),
    };
    let blob = match data {
        FileData::Data(data) => data,
        FileData::Source(source) if source.bytes() > MAX_MCP_INLINE_MEDIA_BYTES => {
            return (
                text_block(format!(
                    "Media ({media_type}, {} bytes) exceeds inline MCP limit; read directly from local file if available.",
                    source.bytes()
                )),
                false,
            );
        }
        FileData::Source(source) => match source.read_base64().await {
            Ok(data) => data,
            Err(reason) => {
                return (
                    text_block(format!("Failed to read media ({media_type}): {reason}")),
                    true,
                );
            }
        },
    };
    let block = match media_kind(&media_type) {
        Some(kind) => serde_json::json!({"type": kind, "data": blob, "mimeType": media_type}),
        None => serde_json::json!({"type": "resource", "resource": {
            "uri": "maka://media/tool-result", "mimeType": media_type, "blob": blob,
        }}),
    };
    (block, false)
}

fn tool_result(content: Vec<Value>, error: bool) -> Value {
    let mut result = Value::Object(serde_json::Map::new());
    result["content"] = Value::Array(content);
    if error {
        result["isError"] = true.into();
    }
    result
}
fn ended_unknown_reply(
    operation_id: &str,
    diagnostic: &str,
    observation: &OperationReply,
    agy_has_read: Option<bool>,
) -> Value {
    if agy_has_read.is_none() || diagnostic.len() <= agy::AGY_RESULT_BYTES {
        let reply = mcp_error(serde_json::json!({
            "message": maka_agent_facts::tool_output::ended_unknown_message(diagnostic),
            "operationId": operation_id,
            "observation": observation,
        }));
        if agy_has_read.is_none() || agy::fits(&reply) {
            return reply;
        }
    }
    agy::bounded_ended_unknown(operation_id, diagnostic)
}

fn map_tool_error(
    operation_id: &str,
    error: &ToolError,
    agy_has_read: Option<bool>,
) -> (Value, Option<Error>) {
    if let ToolError::OperationUnknown { observation, .. } = error
        && let Some(diagnostic) =
            maka_agent_facts::tool_output::ended_unknown_diagnostic(observation)
    {
        return (
            ended_unknown_reply(operation_id, diagnostic, observation, agy_has_read),
            None,
        );
    }
    let (fatal, observation) = match error {
        ToolError::OperationUnknown { observation, .. } => {
            (Some(Error::Unknown), Some(observation))
        }
        ToolError::OperationCleanupUnconfirmed { observation, .. } => {
            (Some(Error::CleanupUnconfirmed), Some(observation))
        }
        ToolError::OutcomeUnknown(_) => (Some(Error::Unknown), None),
        ToolError::CleanupUnconfirmed(_) => (Some(Error::CleanupUnconfirmed), None),
        ToolError::Persistence(message) => (Some(Error::Persistence(message.clone())), None),
        _ => (None, None),
    };
    (
        mcp_error(serde_json::json!({
            "message": error.to_string(),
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
    use maka_tools::{ToolHandler, ToolNesting, ToolRegistration, ToolSemantics};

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
        ) -> BoxFuture<'static, Result<HostToolReturn, ToolError>> {
            unreachable!()
        }
        fn content<'a>(
            &'a self,
            _: &'a DurableToolProjection,
            _: bool,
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
    Tools {
        tools: Some(BoundTools {
            definitions: maka_tools::CodeCells::cell_definitions_for(
                &catalog,
                CodeLanguage::JavaScript,
            ),
            catalog,
            effects: Arc::new(CatalogOnly),
            agy_has_read: None,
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

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::{
        cells::{CellId, CellReply, CellReplyState},
        durable::FactId,
    };

    #[tokio::test]
    async fn external_tool_return_respects_runtime_and_read_availability() {
        let tools = with_nested_read().tools.unwrap();
        let effects = tools.effects.as_ref();
        let render = |text: String, output, is_error, agy_has_read| async move {
            Tools::render_host_return(
                effects,
                Ok(HostToolReturn::Output {
                    id: FactId::new(),
                    returned: ReturnedToolResult {
                        output,
                        projection: DurableToolProjection::Text { text },
                        is_error,
                        loaded_tools: Default::default(),
                        display_budget_chars: None,
                    },
                }),
                &CancellationToken::new(),
                "probe".into(),
                "external:test:1",
                agy_has_read,
            )
            .await
        };
        let text = "中🦀".repeat(1500);
        let (reply, fatal) =
            render(text.clone(), ToolOutput::Text(text.clone()), false, None).await;
        assert!(fatal.is_none());
        assert_eq!(reply["content"][0]["text"], text);

        let escaped = "中🦀\"\\\n\r\t\u{08}\u{0c}\0\u{1f}".repeat(550);
        let cell = CellId::new();
        let (reply, fatal) = render(
            escaped.clone(),
            ToolOutput::Cell(Box::new(CellReply {
                cell,
                state: CellReplyState::Running,
                observation: Value::Null,
            })),
            true,
            Some(false),
        )
        .await;
        assert!(fatal.is_none() && reply["isError"] == true);
        assert!(serde_json::to_vec(&reply).unwrap().len() <= 8000);
        let state: Value =
            serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
        assert!(state["truncated"] == true && state["isError"] == true);
        assert_eq!(
            state["cellStatus"],
            serde_json::json!({"state": "running", "cell_id": cell})
        );
        assert!(state.get("resourceRef").is_none() && state.get("next").is_none());
        let prefix = state["content"].as_str().unwrap();
        assert!(!prefix.is_empty() && escaped.starts_with(prefix));
    }
}
