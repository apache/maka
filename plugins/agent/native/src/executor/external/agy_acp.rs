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
use base64::{Engine, engine::general_purpose::STANDARD};
use maka_agent_facts::{
    executor::{Output, ToolResultDetails, TurnUsage},
    model::ModelUsage,
};
use maka_external_agent::AcpV1Projection;
use runtime::Pipe;
use runtime::string;
use serde_json::json;
use std::borrow::Cow;

const HOST_SERVER: &str = "maka";
const HOST_GUIDANCE: &str = "Use Maka MCP tools (mcp_maka_* or mcp_maka_exec) to read, write, \
and edit workspace files, run commands, coordinate sessions and Rooms, ask the user questions \
(AskUserQuestion), and manage automation. Pass maka:// resource URIs directly to Maka's Read tool. \
For read-only local attachment files or prior conversation context files provided in the prompt \
outside the workspace, use Antigravity's built-in read_file tool (which natively supports text, \
images, PDFs, video, and audio), since Maka's Read tool does not decode PDFs \
and sandboxed workspace modes deny Host private task directories. Otherwise, avoid Antigravity's \
built-in file, terminal, and interactive question tools. You can use the built-in search_web for \
web searches. Do not spawn subagents or leave background processes or tasks running. Maka shuts \
down this agy process tree at the end of each turn.";
const HOST_GUIDANCE_INLINE: &str = "Use the available Maka MCP tools (mcp_maka_* or mcp_maka_exec) \
for Host actions (such as coordinating sessions and Rooms, asking the user questions \
(AskUserQuestion), recalling context, and managing automation). Prior conversation context is \
provided inline in the prompt; use SessionRead or Recall when available to inspect earlier \
history. For read-only local attachment files provided in the prompt outside the workspace, use \
Antigravity's built-in read_file tool (which natively supports text, images, PDFs, video, and \
audio). Otherwise, avoid Antigravity's built-in file, terminal, and interactive question tools. \
You can use the built-in search_web for web searches. Do not spawn subagents or leave background \
processes or tasks running. Maka shuts down this agy process tree at the end of each turn.";

#[expect(
    clippy::too_many_arguments,
    reason = "one invocation owns the original process, protocol and Host bridge"
)]
pub(super) async fn execute(
    config: &NativeCommand,
    cwd: &str,
    request: &Value,
    journal: &mut journal::ProtocolSession,
    output: Arc<dyn OutputSink>,
    bridge: Arc<mcp::Bridge>,
    cancellation: CancellationToken,
    owner: maka_process::isolated::TaskOwner,
) -> Result<Outcome, Error> {
    let observation = journal.observation();
    let descriptor = owner.descriptor();
    let (session, ticket) =
        match agy_front::open(config, cwd, owner, &cancellation, &observation.retired).await {
            Ok(session) => {
                let mut ticket = observation
                    .resources
                    .reserve()
                    .map_err(|_| Error::ObservationRetired)?;
                ticket.start();
                (session, ticket)
            }
            Err(agy_front::OpenError::BeforeLaunch(owner, error)) => {
                let error = if cancellation.is_cancelled() {
                    Error::Cancelled
                } else if observation.retired.is_cancelled() {
                    Error::ObservationRetired
                } else {
                    error
                };
                return runtime::fail_without_launch(&observation, *owner, error).await;
            }
            Err(agy_front::OpenError::Closed(error)) => {
                let mut ticket = observation
                    .resources
                    .reserve()
                    .map_err(|_| Error::ObservationRetired)?;
                ticket.start();
                ticket.complete(Ok(()));
                observation
                    .binding
                    .cleanup(OperationCleanup::Confirmed)
                    .await?;
                return if cancellation.is_cancelled() {
                    Err(Error::Cancelled)
                } else if observation.retired.is_cancelled() {
                    Err(Error::ObservationRetired)
                } else {
                    runtime::preparation_failure(error)
                };
            }
            Err(agy_front::OpenError::Unconfirmed(error)) => {
                let mut ticket = observation
                    .resources
                    .reserve()
                    .map_err(|_| Error::ObservationRetired)?;
                ticket.start();
                ticket.unconfirmed(error.to_string(), descriptor);
                return Err(Error::CleanupUnconfirmed);
            }
        };
    let agy_front::Session {
        stdin,
        stdout,
        child,
    } = session;
    let mut io = Pipe::session(
        stdin,
        stdout,
        observation.clone(),
        cancellation,
        bridge.failed.clone(),
    );
    let protocol = Protocol {
        cwd,
        request,
        journal,
        output,
        bridge: bridge.clone(),
    };
    let stop = io.stop.clone();
    let outcome = {
        let result = protocol.converse(&mut io);
        tokio::pin!(result);
        tokio::select! {
            biased;
            () = stop.cancelled() => { bridge.close_admission(); result.await }
            outcome = &mut result => outcome,
        }
    };
    bridge.close_admission();
    drop(io); // EOF asks this Run's supervisor to close and reap its agy process tree.
    let (closed, bridge_closed) = tokio::join!(
        agy_front::wait_for_close(&descriptor, child),
        bridge.close()
    );
    bridge.clone().original_root_cleanup_signal().await;
    if let Err(error) = closed {
        ticket.unconfirmed(error.to_string(), descriptor);
        return Err(Error::CleanupUnconfirmed);
    }
    ticket.complete(Ok(()));
    observation
        .binding
        .cleanup(OperationCleanup::Confirmed)
        .await?;
    bridge_closed?;
    if matches!(outcome, Err(Error::CleanupUnconfirmed))
        && observation.binding.stop_requested().await?
    {
        let cancelled = Outcome::Cancelled {
            reason: Some("native_stopped".into()),
        };
        observation.closed(cancelled.clone()).await?;
        return Ok(cancelled);
    }
    outcome
}

struct Protocol<'a> {
    cwd: &'a str,
    request: &'a Value,
    journal: &'a mut journal::ProtocolSession,
    output: Arc<dyn OutputSink>,
    bridge: Arc<mcp::Bridge>,
}

impl Protocol<'_> {
    async fn converse(mut self, io: &mut Pipe) -> Result<Outcome, Error> {
        let instructions = turn_instructions(
            self.request["instructions"].as_str(),
            self.bridge.history_delivery(),
        );
        let setup = self.prepare(io, &instructions).await;
        let (session, blocks, model, system_prompt_append, setup_title) = match setup {
            Ok(setup) => setup,
            Err(
                error @ (Error::Cancelled
                | Error::ObservationRetired
                | Error::Persistence(_)
                | Error::CleanupUnconfirmed
                | Error::Unknown),
            ) => return Err(error),
            Err(error) => return runtime::preparation_failure(error),
        };

        let instruction_update = (!system_prompt_append)
            .then(|| self.journal.instruction_update(Some(&instructions)))
            .flatten();
        let prompt = prompt_params(
            &session,
            blocks,
            instruction_update
                .as_ref()
                .map(|update| update.text.as_str()),
        );
        io.turn_started();
        let clock = crate::model_time::ModelTime::new();
        let prompt_id = io
            .begin("session/prompt", prompt)
            .await
            .map_err(unconfirmed)?;
        self.journal
            .bind_task(NativeTask::AntigravityAcp {
                session: session.clone(),
                prompt_id,
            })
            .await?;
        let mut turn = Turn::new(session.clone(), prompt_id, true, true, true);
        turn.clock = Some(clock);
        turn.model = model;
        if let Some(event) = io
            .setup_usage
            .take()
            .filter(|e| e["params"]["sessionId"] == session)
        {
            turn.emit_setup_usage(&event, self.output.as_ref()).await?;
        }
        if let Some(title) = setup_title {
            turn.emit_setup_title(title, self.output.as_ref()).await?;
        }
        let outcome = turn
            .observe(io, self.output.as_ref(), &self.bridge)
            .await
            .map_err(unconfirmed)?;
        if matches!(outcome, Outcome::Completed { .. })
            && let Some(update) = instruction_update
        {
            self.journal.confirm_instructions(update).await?;
        }
        self.journal.closed(outcome.clone()).await?;
        io.turn_finished();
        self.bridge.close_admission();

        Ok(outcome)
    }

    async fn prepare(
        &mut self,
        io: &mut Pipe,
        instructions: &str,
    ) -> Result<(String, Vec<Value>, Option<String>, bool, Option<String>), Error> {
        let initialized = io.request("initialize", initialize_params()).await?;
        if initialized["protocolVersion"] != 1
            || initialized.pointer("/agentCapabilities/mcpCapabilities/http")
                != Some(&Value::Bool(true))
        {
            return Err(Error::Invalid(
                "agy must support ACP 1 with HTTP MCP".into(),
            ));
        }
        let supports_image = initialized.pointer("/agentCapabilities/promptCapabilities/image")
            == Some(&Value::Bool(true));
        let supports_audio = initialized.pointer("/agentCapabilities/promptCapabilities/audio")
            == Some(&Value::Bool(true));
        let supports_embedded = initialized
            .pointer("/agentCapabilities/promptCapabilities/embeddedContext")
            == Some(&Value::Bool(true));
        let system_prompt_append = supports_system_prompt_append(&initialized);
        let system_prompt = system_prompt_append
            .then(|| system_prompt_text(instructions, self.journal.has_delivered_instructions()));
        let (method, params) = open_params(
            self.cwd,
            &self.bridge.url,
            self.bridge.bearer(),
            self.journal.native_session(),
            system_prompt.as_deref(),
        );
        let mut setup_title = None;
        let expected_session = self.journal.native_session().map(str::to_owned);
        let opened = io
            .request_with(method, params, |event| {
                capture_setup_title(&mut setup_title, expected_session.as_deref(), event);
            })
            .await?;
        let session = match self.journal.native_session() {
            Some(previous) => opened["sessionId"].as_str().unwrap_or(previous),
            None => string(&opened, "/sessionId")?,
        }
        .to_owned();
        self.journal.opened(session.clone())?;
        if !self.bridge.listed.is_cancelled() {
            return Err(Error::Invalid(
                "agy ACP did not discover Maka's MCP tools".into(),
            ));
        }
        let model = select_model(io, &session, opened, self.request, &mut setup_title).await?;
        let blocks = prompt_blocks(
            self.request,
            supports_image,
            supports_audio,
            supports_embedded,
        )
        .await?;
        self.bridge.admit()?;
        let setup_title = setup_title.and_then(|(id, title)| (id == session).then_some(title));
        Ok((session, blocks, model, system_prompt_append, setup_title))
    }
}

fn supports_system_prompt_append(initialized: &Value) -> bool {
    initialized.pointer("/agentCapabilities/_meta/antigravity/systemPrompt/append")
        == Some(&Value::Bool(true))
}

fn turn_instructions(
    instructions: Option<&str>,
    delivery: history::HistoryDelivery,
) -> Cow<'static, str> {
    let guidance = match delivery {
        history::HistoryDelivery::File => HOST_GUIDANCE,
        history::HistoryDelivery::Inline => HOST_GUIDANCE_INLINE,
    };
    match instructions.filter(|text| !text.trim().is_empty()) {
        Some(text) => format!("{guidance}\n\n{text}").into(),
        None => guidance.into(),
    }
}

fn system_prompt_text(instructions: &str, had_user_block: bool) -> Cow<'_, str> {
    if had_user_block {
        journal::instruction_text(Some(instructions)).into()
    } else {
        instructions.into()
    }
}

fn open_params(
    cwd: &str,
    bridge_url: &str,
    bearer: impl std::fmt::Display,
    session: Option<&str>,
    system_prompt: Option<&str>,
) -> (&'static str, Value) {
    let mut antigravity = json!({"eagerMcpServers":[HOST_SERVER]});
    if let Some(instructions) = system_prompt {
        antigravity["systemPrompt"] = json!({"append": instructions});
    }
    let mut params = json!({
        "cwd":cwd,
        "mcpServers":[{
            "type":"http", "name":HOST_SERVER, "url":bridge_url,
            "headers":[{"name":"Authorization", "value":format!("Bearer {bearer}")}]
        }],
        "_meta":{"antigravity":antigravity}
    });
    let method = if let Some(session) = session {
        params["sessionId"] = session.into();
        "session/resume"
    } else {
        "session/new"
    };
    (method, params)
}

fn prompt_params(session: &str, mut blocks: Vec<Value>, instruction_update: Option<&str>) -> Value {
    if let Some(text) = instruction_update {
        blocks.insert(
            0,
            json!({"type":"text","text":runtime::instruction_message(text)}),
        );
    }
    json!({"sessionId":session,"prompt":blocks})
}

fn initialize_params() -> Value {
    json!({"protocolVersion":1,"clientCapabilities":{},"clientInfo":{
        "name":"maka","title":"Maka","version":env!("CARGO_PKG_VERSION")
    }})
}

fn unconfirmed(error: Error) -> Error {
    match error {
        Error::Invalid(_) | Error::Provider(_) | Error::Cancelled => {
            tracing::debug!(%error, "agy ACP prompt could not be confirmed");
            Error::Unknown
        }
        other => other,
    }
}

fn config_value<'a>(config: &'a Value, category: &str) -> Option<(&'a str, &'a str)> {
    let option = config["configOptions"]
        .as_array()?
        .iter()
        .find(|option| option["category"] == category)?;
    Some((option["id"].as_str()?, option["currentValue"].as_str()?))
}

async fn select_model(
    io: &mut Pipe,
    session: &str,
    mut config: Value,
    request: &Value,
    setup_title: &mut Option<(String, String)>,
) -> Result<Option<String>, Error> {
    let mut model_id = active_model(&config);
    if let Some(model) = request["model"]
        .as_str()
        .filter(|&model| model != "default")
        && config
            .pointer("/models/currentModelId")
            .and_then(Value::as_str)
            != Some(model)
    {
        let (id, _) = config_value(&config, "model")
            .ok_or_else(|| Error::Invalid("agy ACP did not advertise model selection".into()))?;
        config = io
            .request_with(
                "session/set_config_option",
                json!({"sessionId":session,"configId":id,"value":model}),
                |event| capture_setup_title(setup_title, Some(session), event),
            )
            .await?;
        model_id = active_model(&config).or(model_id);
        let selected = config_value(&config, "model").map(|(_, value)| value);
        // agy exposes a combined ID in its model catalog and separate config values.
        let confirmed = selected.is_some_and(|selected| {
            selected == model
                || config_value(&config, "thought_level").is_some_and(|(_, level)| {
                    model
                        .strip_prefix(selected)
                        .and_then(|suffix| suffix.strip_prefix('-'))
                        == Some(level)
                })
        });
        if !confirmed {
            return Err(Error::Invalid(format!(
                "agy ACP did not select model {model}"
            )));
        }
    }
    if let Some(level) = request["effort"].as_str() {
        let (id, current) = config_value(&config, "thought_level").ok_or_else(|| {
            Error::Invalid("agy ACP did not advertise a thinking level for this model".into())
        })?;
        if current != level {
            let updated = io
                .request_with(
                    "session/set_config_option",
                    json!({"sessionId":session,"configId":id,"value":level}),
                    |event| capture_setup_title(setup_title, Some(session), event),
                )
                .await?;
            model_id = active_model(&updated).or(model_id);
            if config_value(&updated, "thought_level").map(|(_, value)| value) != Some(level) {
                return Err(Error::Invalid(format!(
                    "agy ACP did not select thinking level {level}"
                )));
            }
        }
    }
    Ok(model_id)
}

fn active_model(config: &Value) -> Option<String> {
    config_value(config, "model")
        .map(|(_, current)| current)
        .or_else(|| config.pointer("/models/currentModelId")?.as_str())
        .map(str::to_owned)
}

async fn prompt_blocks(
    request: &Value,
    supports_image: bool,
    supports_audio: bool,
    supports_embedded: bool,
) -> Result<Vec<Value>, Error> {
    // A user can send just attachments. Validate the assembled prompt, not its caption.
    let mut text = request["message"]
        .as_str()
        .ok_or_else(|| Error::Invalid("Missing agy prompt message".into()))?
        .to_owned();
    let mut remaining_frame_bytes =
        attachments::MAX_ACP_INLINE_FRAME_BYTES.saturating_sub(text.len() as u64);
    let mut blocks = Vec::new();
    let mut fallback_files = Vec::new();

    for image in request["images"].as_array().into_iter().flatten() {
        let path = string(image, "/path")?;
        let mime = string(image, "/mediaType")?;
        let meta = tokio::fs::metadata(path)
            .await
            .map_err(|error| Error::Provider(format!("Cannot stat agy ACP image: {error}")))?;
        let frame_cost = attachments::inline_media_frame_cost(meta.len());
        if supports_image && frame_cost <= remaining_frame_bytes {
            remaining_frame_bytes = remaining_frame_bytes.saturating_sub(frame_cost);
            let bytes = tokio::fs::read(path)
                .await
                .map_err(|error| Error::Provider(format!("Cannot read agy ACP image: {error}")))?;
            let data = tokio::task::spawn_blocking(move || STANDARD.encode(bytes))
                .await
                .map_err(|error| {
                    Error::Provider(format!("Cannot encode agy ACP image: {error}"))
                })?;
            blocks.push(json!({"type":"image","data":data,"mimeType":mime}));
        } else {
            let name = std::path::Path::new(path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("image")
                .to_owned();
            fallback_files.push(attachments::MaterializedFile {
                name,
                mime_type: mime.to_owned(),
                bytes: meta.len(),
                path: path.to_owned(),
            });
        }
    }

    for file in request["files"].as_array().into_iter().flatten() {
        let name = string(file, "/name")?;
        let mime = string(file, "/mimeType")?;
        let path = string(file, "/path")?;
        let bytes_len = file
            .get("bytes")
            .and_then(Value::as_u64)
            .unwrap_or(u64::MAX);
        let frame_cost = attachments::inline_media_frame_cost(bytes_len);
        let within_budget = frame_cost <= remaining_frame_bytes;
        if mime.starts_with("audio/") && within_budget && (supports_audio || supports_embedded) {
            remaining_frame_bytes = remaining_frame_bytes.saturating_sub(frame_cost);
            let bytes = tokio::fs::read(path)
                .await
                .map_err(|error| Error::Provider(format!("Cannot read agy ACP audio: {error}")))?;
            let data = tokio::task::spawn_blocking(move || STANDARD.encode(bytes))
                .await
                .map_err(|error| {
                    Error::Provider(format!("Cannot encode agy ACP audio: {error}"))
                })?;
            if supports_audio {
                blocks.push(json!({"type":"audio","data":data,"mimeType":mime}));
            } else {
                let uri = reqwest::Url::from_file_path(path)
                    .map(|u| u.to_string())
                    .unwrap_or_else(|()| format!("file://{path}"));
                blocks.push(json!({
                    "type":"resource",
                    "resource":{"uri":uri,"mimeType":mime,"blob":data}
                }));
            }
        } else if (mime.starts_with("video/") || mime == "application/pdf")
            && within_budget
            && supports_embedded
        {
            remaining_frame_bytes = remaining_frame_bytes.saturating_sub(frame_cost);
            let bytes = tokio::fs::read(path)
                .await
                .map_err(|error| Error::Provider(format!("Cannot read agy ACP media: {error}")))?;
            let data = tokio::task::spawn_blocking(move || STANDARD.encode(bytes))
                .await
                .map_err(|error| {
                    Error::Provider(format!("Cannot encode agy ACP media: {error}"))
                })?;
            let uri = reqwest::Url::from_file_path(path)
                .map(|u| u.to_string())
                .unwrap_or_else(|()| format!("file://{path}"));
            blocks.push(json!({
                "type":"resource",
                "resource":{"uri":uri,"mimeType":mime,"blob":data}
            }));
        } else {
            fallback_files.push(attachments::MaterializedFile {
                name: name.to_owned(),
                mime_type: mime.to_owned(),
                bytes: bytes_len,
                path: path.to_owned(),
            });
        }
    }

    attachments::append_file_summary(&mut text, &fallback_files);
    if !text.is_empty() {
        blocks.insert(0, json!({"type":"text","text":text}));
    }
    if blocks.is_empty() {
        return Err(Error::Invalid("Empty agy prompt".into()));
    }
    Ok(blocks)
}

struct Turn {
    session: String,
    prompt_id: u64,
    projection: AcpV1Projection,
    context: bool,
    session_title: bool,
    live_turn_usage: bool,
    model: Option<String>,
    clock: Option<crate::model_time::ModelTime>,
    last_turn_usage: Option<TurnUsage>,
    host_calls: std::collections::BTreeSet<String>,
}

impl Turn {
    fn new(
        session: String,
        prompt_id: u64,
        context: bool,
        session_title: bool,
        live_turn_usage: bool,
    ) -> Self {
        Self {
            context,
            session_title,
            live_turn_usage,
            model: None,
            clock: None,
            last_turn_usage: None,
            projection: AcpV1Projection::new(session.clone(), format!("agy:{prompt_id}")),
            session,
            prompt_id,
            host_calls: Default::default(),
        }
    }

    async fn emit_setup_title(
        &mut self,
        title: String,
        output: &dyn OutputSink,
    ) -> Result<(), Error> {
        if self.session_title {
            self.projection.emit_normalized_title(title, output).await?;
        }
        Ok(())
    }

    async fn emit_context_usage(
        &self,
        update: &Value,
        output: &dyn OutputSink,
    ) -> Result<(), Error> {
        if self.context
            && let (Some(used), Some(window)) = (
                update["used"].as_u64(),
                update["size"].as_u64().and_then(std::num::NonZeroU64::new),
            )
        {
            output
                .emit(Output::ContextUsage(
                    maka_agent_facts::executor::ContextUsage {
                        used,
                        window,
                        model: self.model.clone(),
                    },
                ))
                .await?;
        }
        Ok(())
    }

    async fn emit_setup_usage(&self, event: &Value, output: &dyn OutputSink) -> Result<(), Error> {
        if event["method"] == "session/update"
            && event["params"]["sessionId"] == self.session
            && event["params"]["update"]["sessionUpdate"] == "usage_update"
        {
            self.emit_context_usage(&event["params"]["update"], output)
                .await?;
        }
        Ok(())
    }

    async fn emit_turn_usage(
        &mut self,
        usage: TurnUsage,
        model_time_ms: Option<u64>,
        output: &dyn OutputSink,
    ) -> Result<(), Error> {
        if self.last_turn_usage.as_ref() == Some(&usage) {
            return Ok(());
        }
        self.last_turn_usage = Some(usage.clone());
        output.turn_usage(usage, model_time_ms).await
    }

    async fn observe(
        &mut self,
        io: &mut Pipe,
        output: &dyn OutputSink,
        bridge: &mcp::Bridge,
    ) -> Result<Outcome, Error> {
        let mut cancel_deadline = None;
        loop {
            let event = if let Some(deadline) = cancel_deadline {
                tokio::time::timeout_at(deadline, io.next())
                    .await
                    .map_err(|_| Error::CleanupUnconfirmed)??
            } else {
                match io.next().await {
                    Err(Error::Cancelled) if io.stop.is_cancelled() => {
                        bridge.close_admission();
                        io.cancellation = CancellationToken::new();
                        io.failed = CancellationToken::new();
                        io.control("session/cancel", json!({"sessionId":self.session}))
                            .await;
                        cancel_deadline =
                            Some(tokio::time::Instant::now() + runtime::INTERRUPT_TIMEOUT);
                        continue;
                    }
                    event => event?,
                }
            };
            if event.get("method").is_some() && event.get("id").is_some() {
                return io.unsupported(event).await;
            }
            if let Some(outcome) = self.event(event, output).await? {
                return Ok(outcome);
            }
        }
    }

    async fn event(
        &mut self,
        mut event: Value,
        output: &dyn OutputSink,
    ) -> Result<Option<Outcome>, Error> {
        if is_response(&event, self.prompt_id) {
            let result = &event["result"];
            let reason = result["stopReason"].as_str();
            let completed = reason == Some("end_turn");
            let failure = match reason {
                Some("end_turn" | "cancelled") => None,
                Some("max_tokens" | "max_turn_requests" | "refusal") => reason,
                _ if event
                    .pointer("/error/code")
                    .and_then(Value::as_i64)
                    .is_some()
                    && event
                        .pointer("/error/message")
                        .and_then(Value::as_str)
                        .is_some() =>
                {
                    event.pointer("/error/message").and_then(Value::as_str)
                }
                _ => return Err(Error::Unknown),
            };
            self.projection.finish(output, completed).await?;
            if let Some(usage) = usage(result) {
                let model_time_ms = self
                    .clock
                    .as_ref()
                    .and_then(crate::model_time::ModelTime::millis);
                self.emit_turn_usage(usage, model_time_ms, output).await?;
            }
            return Ok(Some(match (reason, failure) {
                (Some("end_turn"), _) => Outcome::Completed {
                    message_id: self.projection.last_body_message_id(),
                },
                (Some("cancelled"), _) => Outcome::Cancelled {
                    reason: Some("native_interrupted".into()),
                },
                (_, Some(message)) => Outcome::Failed {
                    message: format!("agy ACP turn ended: {message}"),
                    code: Some("native_turn_failed".into()),
                    recoverable: false,
                },
                _ => return Err(Error::Unknown),
            }));
        }
        if event["method"] == "session/update" {
            let mut params = event["params"].take();
            if params["sessionId"] != self.session {
                return Err(Error::Unknown);
            }
            let update = &params["update"];
            if update["sessionUpdate"] == "plan"
                && let Some(entries) = update["entries"].as_array()
            {
                output.current_plan_item(
                    entries
                        .iter()
                        .find(|entry| entry["status"] == "in_progress")
                        .and_then(|entry| entry["content"].as_str()),
                );
            }
            if update["sessionUpdate"] == "usage_update" {
                self.emit_context_usage(update, output).await?;
                if self.live_turn_usage
                    && let Some(turn_usage) = update
                        .pointer("/_meta/antigravity/turnUsage")
                        .and_then(parse_usage)
                {
                    let model_time_ms = self
                        .clock
                        .as_ref()
                        .and_then(crate::model_time::ModelTime::snapshot_millis);
                    self.emit_turn_usage(turn_usage, model_time_ms, output)
                        .await?;
                }
                return Ok(None);
            }
            if update["sessionUpdate"] == "session_info_update" && !self.session_title {
                return Ok(None);
            }
            if matches!(
                update["sessionUpdate"].as_str(),
                Some("tool_call" | "tool_call_update")
            ) {
                let id = string(update, "/toolCallId")?;
                if let Some(clock) = &mut self.clock {
                    clock.observe_tool(
                        id,
                        matches!(
                            update["status"].as_str(),
                            Some("completed" | "failed" | "cancelled")
                        ),
                    );
                }
                // The Host bridge already emits the canonical Maka tool card.
                if update["name"]
                    .as_str()
                    .is_some_and(|name| name.starts_with("mcp_maka_"))
                {
                    self.host_calls.insert(id.into());
                }
                if self.host_calls.contains(id) {
                    self.projection.close_message(output).await?;
                    return Ok(None);
                }
            }
            if let Some(exit_code) = command_result(&mut params["update"]) {
                self.projection
                    .update_json(params, &CommandResult { output, exit_code })
                    .await?;
            } else {
                self.projection.update_json(params, output).await?;
            }
        }
        Ok(None)
    }
}

fn command_result(update: &mut Value) -> Option<i32> {
    if update["name"] != "run_command"
        || !matches!(update["status"].as_str(), Some("completed" | "failed"))
    {
        return None;
    }
    let exit_code = i32::try_from(update["rawOutput"]["exit_code"].as_i64()?).ok()?;
    if let Some(raw) = update["rawOutput"]["output"].as_str() {
        let (body, _) = command_output(raw);
        update["content"] = json!([{
            "type":"content",
            "content":{"type":"text","text":body.replace('\0', "\\0")}
        }]);
    }
    if exit_code != 0 {
        update["status"] = "failed".into();
    }
    Some(exit_code)
}

fn command_output(raw: &str) -> (&str, Option<i32>) {
    let mut body = raw;
    for label in ["Created At: ", "Completed At: "] {
        if body.starts_with(label) {
            let Some((_, rest)) = body.split_once('\n') else {
                return (raw, None);
            };
            body = rest;
        }
    }
    let (status, rest) = body.split_once('\n').unwrap_or((body, ""));
    let code = status
        .strip_prefix("Command exited with code ")
        .and_then(|code| code.trim_end_matches('\r').strip_suffix('.'))
        .and_then(|code| code.parse::<i32>().ok());
    match (code, rest.trim_start_matches(['\r', '\n'])) {
        (Some(code), "") => ("", Some(code)),
        (Some(code), rest)
            if let Some(output) = rest
                .strip_prefix("Command output:\n")
                .or_else(|| rest.strip_prefix("Command output:\r\n")) =>
        {
            (output, Some(code))
        }
        _ => (raw, None),
    }
}

struct CommandResult<'a> {
    output: &'a dyn OutputSink,
    exit_code: i32,
}

impl OutputSink for CommandResult<'_> {
    fn emit(&self, mut event: Output) -> BoxFuture<'_, Result<(), Error>> {
        if let Output::ToolResult { details, .. } = &mut event {
            *details = Some(ToolResultDetails {
                exit_code: Some(self.exit_code),
                duration_ms: None,
            });
        }
        self.output.emit(event)
    }
}

fn is_response(row: &Value, id: u64) -> bool {
    row["id"].as_u64() == Some(id) && row.get("method").is_none()
}

fn usage(result: &Value) -> Option<TurnUsage> {
    parse_usage(&result["usage"])
}

fn parse_usage(value: &Value) -> Option<TurnUsage> {
    let usage = value.as_object()?;
    let counter = |key| usage.get(key).and_then(Value::as_u64);
    let cache_read_tokens = counter("cachedReadTokens");
    let cache_write_tokens = counter("cachedWriteTokens");
    Some(TurnUsage {
        tokens: ModelUsage {
            input_tokens: counter("inputTokens").map(|uncached| {
                uncached
                    .saturating_add(cache_read_tokens.unwrap_or(0))
                    .saturating_add(cache_write_tokens.unwrap_or(0))
            }),
            output_tokens: counter("outputTokens"),
            cache_read_tokens,
            cache_write_tokens,
            reasoning_tokens: counter("thoughtTokens"),
        },
        total_tokens: counter("totalTokens"),
        duration_ms: None,
    })
}

fn capture_setup_title(
    slot: &mut Option<(String, String)>,
    expected_session: Option<&str>,
    event: &Value,
) {
    if event["method"] != "session/update"
        || event
            .pointer("/params/update/sessionUpdate")
            .and_then(Value::as_str)
            != Some("session_info_update")
    {
        return;
    }
    let Some(session_id) = event.pointer("/params/sessionId").and_then(Value::as_str) else {
        return;
    };
    if expected_session.is_some_and(|expected| expected != session_id) {
        return;
    }
    if let Some(title) = event
        .pointer("/params/update/title")
        .and_then(Value::as_str)
        .and_then(maka_session_title::normalize)
    {
        *slot = Some((session_id.to_owned(), title));
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "replay mirrors the versioned Antigravity ACP task binding"
)]
pub(super) async fn replay(
    context: bool,
    session_title: bool,
    live_turn_usage: bool,
    session: &str,
    prompt_id: u64,
    input: &mut replay::Stream,
    stream: &mut replay::Stream,
    output: &dyn OutputSink,
) -> Result<Outcome, Error> {
    if prompt_id < 3 {
        return Err(Error::Unknown);
    }
    loop {
        let row = input.required().await?;
        if row["id"].as_u64() == Some(prompt_id) {
            if row["method"] != "session/prompt"
                || row["params"]["sessionId"] != session
                || !row["params"]["prompt"].is_array()
            {
                return Err(Error::Unknown);
            }
            break;
        }
    }
    while let Some(row) = input.next().await? {
        if row["params"]["sessionId"] != session
            || !matches!(
                row["method"].as_str(),
                Some("session/cancel" | "session/close")
            )
        {
            return Err(Error::Unknown);
        }
    }

    // Setup may replay history or a prior instructions-only prompt. Its final RPC
    // acknowledgement precedes the current prompt, which is the only turn projected.
    let mut setup_usage = None;
    let mut setup_title = None;
    let mut model = None;
    loop {
        let event = stream.required().await?;
        if let Some(current) = active_model(&event["result"]) {
            model = Some(current);
        }
        if session_title {
            capture_setup_title(&mut setup_title, Some(session), &event);
        }
        if context
            && event["method"] == "session/update"
            && event["params"]["sessionId"] == session
            && event
                .pointer("/params/update/sessionUpdate")
                .and_then(Value::as_str)
                == Some("usage_update")
        {
            setup_usage = Some(event);
            continue;
        }
        if is_response(&event, prompt_id - 1) && event.get("result").is_some() {
            break;
        }
    }
    let mut turn = Turn::new(
        session.into(),
        prompt_id,
        context,
        session_title,
        live_turn_usage,
    );
    turn.model = model;
    if let Some(event) = setup_usage {
        turn.emit_setup_usage(&event, output).await?;
    }
    if let Some((_, title)) = setup_title {
        turn.emit_setup_title(title, output).await?;
    }
    loop {
        let event = stream.required().await?;
        if let Some(outcome) = turn.event(event, output).await? {
            return Ok(outcome);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agy_usage_includes_cache_in_input_once() {
        let report = usage(&json!({"usage": {
            "inputTokens": 10, "cachedReadTokens": 50, "cachedWriteTokens": 20,
            "outputTokens": 30, "thoughtTokens": 12
        }}))
        .unwrap();
        assert_eq!(report.tokens.input_tokens, Some(80));
        assert_eq!(report.tokens.total_tokens(), 110);
    }

    #[tokio::test]
    async fn captionless_video_and_image_reach_agy_prompt_as_bytes_or_path() {
        let dir = tempfile::tempdir().unwrap();
        let name = "ScreenRecording_01-02-2026 12-34-56_1.mp4";
        let path = dir.path().join(name);
        let image = dir.path().join("0.png");
        let movie = b"\0\0\0\x14ftypmp42\0\0\0\0isom";
        tokio::fs::write(&path, movie).await.unwrap();
        tokio::fs::write(&image, b"png").await.unwrap();
        let request = json!({
            "message": "",
            "images": [{"mediaType": "image/png", "path": image}],
            "files": [{"name": name, "mimeType": "video/mp4", "bytes": movie.len(), "path": path}]
        });

        let embedded = prompt_blocks(&request, true, false, true).await.unwrap();
        assert_eq!(embedded.len(), 2);
        assert_eq!(embedded[0]["type"], "image");
        assert_eq!(embedded[1]["resource"]["mimeType"], "video/mp4");
        assert_eq!(embedded[1]["resource"]["blob"], STANDARD.encode(movie));

        let local = prompt_blocks(&request, true, false, false).await.unwrap();
        let summary = local[0]["text"].as_str().unwrap();
        assert!(summary.contains(&serde_json::to_string(&path).unwrap()));
        assert!(summary.contains("video/mp4"));
        assert_eq!(local[1]["type"], "image");
    }

    #[tokio::test]
    async fn video_only_over_frame_budget_keeps_the_local_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mov");
        let bytes = 6 * 1024 * 1024;
        let file = tokio::fs::File::create(&path).await.unwrap();
        file.set_len(bytes).await.unwrap();
        drop(file);
        let request = json!({
            "message": "",
            "images": [],
            "files": [{
                "name": "clip.mov", "mimeType": "video/quicktime", "bytes": bytes, "path": path
            }]
        });
        let blocks = prompt_blocks(&request, true, false, true).await.unwrap();
        assert_eq!(blocks.len(), 1);
        let summary = blocks[0]["text"].as_str().unwrap();
        assert!(summary.contains(&serde_json::to_string(&path).unwrap()));
    }

    #[derive(Default)]
    struct UsageSink {
        events: tokio::sync::Mutex<Vec<(Output, Option<u64>)>>,
    }

    impl OutputSink for UsageSink {
        fn turn_usage(
            &self,
            usage: TurnUsage,
            model_time_ms: Option<u64>,
        ) -> BoxFuture<'_, Result<(), Error>> {
            Box::pin(async move {
                self.events
                    .lock()
                    .await
                    .push((Output::TurnUsage { usage }, model_time_ms));
                Ok(())
            })
        }

        fn emit(&self, output: Output) -> BoxFuture<'_, Result<(), Error>> {
            Box::pin(async move {
                self.events.lock().await.push((output, None));
                Ok(())
            })
        }
    }

    #[tokio::test]
    async fn single_frame_terminal_tool_call_and_duplicate_updates_preserve_model_time() {
        let mut turn = Turn::new("s1".into(), 3, true, true, true);
        let turn_started = std::time::Instant::now();
        turn.clock = Some(crate::model_time::ModelTime::new());
        let sink = UsageSink::default();

        tokio::time::sleep(Duration::from_millis(25)).await;
        turn.event(
            json!({
                "method": "session/update",
                "params": {
                    "sessionId": "s1",
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "tc_instant_fail",
                        "name": "read_file",
                        "title": "Read file",
                        "status": "failed"
                    }
                }
            }),
            &sink,
        )
        .await
        .unwrap();
        let tool_started = std::time::Instant::now();
        turn.event(
            json!({
                "method": "session/update",
                "params": {
                    "sessionId": "s1",
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "tc_wait",
                        "name": "mcp_maka_exec",
                        "title": "Run mcp_maka_exec",
                        "status": "in_progress"
                    }
                }
            }),
            &sink,
        )
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        let tool_wait_ms = tool_started.elapsed().as_millis() as u64;
        for _ in 0..2 {
            turn.event(
                json!({
                    "method": "session/update",
                    "params": {
                        "sessionId": "s1",
                        "update": {
                            "sessionUpdate": "tool_call_update",
                            "toolCallId": "tc_wait",
                            "name": "mcp_maka_exec",
                            "status": "completed"
                        }
                    }
                }),
                &sink,
            )
            .await
            .unwrap();
        }
        let outcome = turn
            .event(
                json!({
                    "id": 3,
                    "result": {
                        "stopReason": "end_turn",
                        "usage": {
                            "inputTokens": 100,
                            "outputTokens": 42,
                            "totalTokens": 142
                        }
                    }
                }),
                &sink,
            )
            .await
            .unwrap();
        let total_ms = turn_started.elapsed().as_millis() as u64;
        assert!(matches!(outcome, Some(Outcome::Completed { .. })));

        let events = sink.events.lock().await;
        let turn_usages: Vec<_> = events
            .iter()
            .filter_map(|(output, ms)| match output {
                Output::TurnUsage { usage } => Some((usage, *ms)),
                _ => None,
            })
            .collect();
        assert_eq!(turn_usages.len(), 1);
        assert_eq!(turn_usages[0].0.tokens.output_tokens, Some(42));
        let model_ms = turn_usages[0]
            .1
            .expect("model_time_ms must survive single-frame and duplicate terminal tools");
        assert!(
            model_ms > 0 && total_ms.saturating_sub(model_ms) >= tool_wait_ms.saturating_sub(15),
            "expected paired tool wait ({tool_wait_ms}ms) deducted from total ({total_ms}ms), got model_ms={model_ms}ms"
        );
    }

    #[tokio::test]
    async fn usage_update_during_active_tool_keeps_snapshot_model_time_when_prompt_usage_matches() {
        let mut turn = Turn::new("s1".into(), 3, true, true, true);
        let turn_started = std::time::Instant::now();
        turn.clock = Some(crate::model_time::ModelTime::new());
        let sink = UsageSink::default();

        tokio::time::sleep(Duration::from_millis(25)).await;
        let tool_started = std::time::Instant::now();
        turn.event(
            json!({
                "method": "session/update",
                "params": {
                    "sessionId": "s1",
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "tc_running",
                        "name": "mcp_maka_exec",
                        "title": "Run mcp_maka_exec",
                        "status": "in_progress"
                    }
                }
            }),
            &sink,
        )
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let tool_so_far_ms = tool_started.elapsed().as_millis() as u64;
        turn.event(
            json!({
                "method": "session/update",
                "params": {
                    "sessionId": "s1",
                    "update": {
                        "sessionUpdate": "usage_update",
                        "used": 1600,
                        "size": 1048576,
                        "_meta": {
                            "antigravity": {
                                "turnUsage": {
                                    "inputTokens": 1500,
                                    "outputTokens": 100,
                                    "totalTokens": 1600
                                }
                            }
                        }
                    }
                }
            }),
            &sink,
        )
        .await
        .unwrap();
        let snapshot_total_ms = turn_started.elapsed().as_millis() as u64;
        turn.event(
            json!({
                "method": "session/update",
                "params": {
                    "sessionId": "s1",
                    "update": {
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": "tc_running",
                        "name": "mcp_maka_exec",
                        "status": "completed"
                    }
                }
            }),
            &sink,
        )
        .await
        .unwrap();
        turn.event(
            json!({
                "id": 3,
                "result": {
                    "stopReason": "end_turn",
                    "usage": {
                        "inputTokens": 1500,
                        "outputTokens": 100,
                        "totalTokens": 1600
                    }
                }
            }),
            &sink,
        )
        .await
        .unwrap();

        let events = sink.events.lock().await;
        let turn_usages: Vec<_> = events
            .iter()
            .filter_map(|(output, ms)| match output {
                Output::TurnUsage { usage } => Some((usage.tokens.output_tokens, *ms)),
                _ => None,
            })
            .collect();
        assert_eq!(turn_usages.len(), 1);
        assert_eq!(turn_usages[0].0, Some(100));
        let model_ms = turn_usages[0]
            .1
            .expect("mid-tool usage_update must capture snapshot model_time_ms");
        assert!(
            model_ms > 0
                && snapshot_total_ms.saturating_sub(model_ms) >= tool_so_far_ms.saturating_sub(15),
            "expected active tool wait ({tool_so_far_ms}ms) deducted at snapshot ({snapshot_total_ms}ms), got model_ms={model_ms}ms"
        );
    }

    #[tokio::test]
    async fn live_turn_usage_binding_version_and_v7_v8_replay_parity() {
        use sha2::{Digest, Sha256};

        let binding = NativeBinding {
            adapter_version: LIVE_TURN_USAGE_VERSION,
            command_basis: "agy".into(),
            resource: maka_process::isolated::Descriptor {
                resource_ref: std::path::PathBuf::from("."),
            },
            snapshot: None,
            task: NativeTask::AntigravityAcp {
                session: "s1".into(),
                prompt_id: 3,
            },
        };
        assert!(binding.supported());

        let input_rows = [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            json!({"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":"/"}}),
            json!({"jsonrpc":"2.0","id":3,"method":"session/prompt","params":{"sessionId":"s1","prompt":[{"type":"text","text":"hi"}]}}),
        ];
        let step1_usage = json!({
            "method": "session/update",
            "params": {
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "usage_update",
                    "used": 1200,
                    "size": 1048576,
                    "_meta": {
                        "antigravity": {
                            "turnUsage": {
                                "inputTokens": 1130,
                                "outputTokens": 70,
                                "totalTokens": 1200
                            }
                        }
                    }
                }
            }
        });
        let step2_usage = json!({
            "method": "session/update",
            "params": {
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "usage_update",
                    "used": 1320,
                    "size": 1048576,
                    "_meta": {
                        "antigravity": {
                            "turnUsage": {
                                "inputTokens": 1200,
                                "outputTokens": 120,
                                "totalTokens": 1320
                            }
                        }
                    }
                }
            }
        });
        let prompt_resp = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "result": {
                "stopReason": "end_turn",
                "usage": {
                    "inputTokens": 1200,
                    "outputTokens": 120,
                    "totalTokens": 1320
                }
            }
        });
        let stream_rows = [
            json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}),
            json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}),
            step1_usage.clone(),
            step2_usage.clone(),
            prompt_resp.clone(),
        ];

        let dir = tempfile::tempdir().unwrap();
        let make_streams = |name: &str| {
            let in_path = dir.path().join(format!("{name}.in"));
            let out_path = dir.path().join(format!("{name}.out"));
            std::fs::write(
                &in_path,
                input_rows
                    .iter()
                    .map(Value::to_string)
                    .collect::<Vec<_>>()
                    .join(
                        "
",
                    )
                    + "
",
            )
            .unwrap();
            std::fs::write(
                &out_path,
                stream_rows
                    .iter()
                    .map(Value::to_string)
                    .collect::<Vec<_>>()
                    .join(
                        "
",
                    )
                    + "
",
            )
            .unwrap();
            (
                replay::Stream::new(
                    std::fs::File::open(&in_path).unwrap(),
                    CancellationToken::new(),
                    CancellationToken::new(),
                ),
                replay::Stream::new(
                    std::fs::File::open(&out_path).unwrap(),
                    CancellationToken::new(),
                    CancellationToken::new(),
                ),
            )
        };

        let prefix_hash = |outputs: &[Output]| -> [u8; 32] {
            let mut acc = [0u8; 32];
            for item in outputs {
                let hash = Sha256::digest(serde_json::to_vec(item).unwrap());
                let mut next = Sha256::new();
                next.update(acc);
                next.update(hash);
                acc = next.finalize().into();
            }
            acc
        };

        let (mut in_v7, mut out_v7) = make_streams("v7");
        let sink_v7 = UsageSink::default();
        replay(
            true,
            true,
            false,
            "s1",
            3,
            &mut in_v7,
            &mut out_v7,
            &sink_v7,
        )
        .await
        .unwrap();
        let v7_usages: Vec<_> = sink_v7
            .events
            .lock()
            .await
            .iter()
            .filter_map(|(output, _)| match output {
                Output::TurnUsage { usage } => Some(usage.tokens.output_tokens),
                _ => None,
            })
            .collect();
        assert_eq!(v7_usages, vec![Some(120)]);

        let (mut in_v8, mut out_v8) = make_streams("v8");
        let sink_v8 = UsageSink::default();
        replay(true, true, true, "s1", 3, &mut in_v8, &mut out_v8, &sink_v8)
            .await
            .unwrap();
        let v8_outputs: Vec<Output> = sink_v8
            .events
            .lock()
            .await
            .iter()
            .map(|(output, _)| output.clone())
            .collect();

        let mut live_turn = Turn::new("s1".into(), 3, true, true, true);
        live_turn.clock = Some(crate::model_time::ModelTime::new());
        let live_sink = UsageSink::default();
        live_turn.event(step1_usage, &live_sink).await.unwrap();
        live_turn.event(step2_usage, &live_sink).await.unwrap();
        live_turn.event(prompt_resp, &live_sink).await.unwrap();
        let live_outputs: Vec<Output> = live_sink
            .events
            .lock()
            .await
            .iter()
            .map(|(output, _)| output.clone())
            .collect();

        assert_eq!(v8_outputs, live_outputs);
        assert_eq!(prefix_hash(&v8_outputs), prefix_hash(&live_outputs));
    }

    #[tokio::test]
    async fn live_usage_update_emits_step_turn_usage_without_duplicating_final_prompt_usage() {
        let mut turn = Turn::new("s1".into(), 3, true, true, true);
        turn.clock = Some(crate::model_time::ModelTime::new());
        let sink = UsageSink::default();

        turn.emit_setup_usage(
            &json!({
                "method": "session/update",
                "params": {
                    "sessionId": "s1",
                    "update": {
                        "sessionUpdate": "usage_update",
                        "used": 500,
                        "size": 1048576,
                        "_meta": {
                            "antigravity": {
                                "turnUsage": {
                                    "inputTokens": 450,
                                    "outputTokens": 50,
                                    "totalTokens": 500
                                }
                            }
                        }
                    }
                }
            }),
            &sink,
        )
        .await
        .unwrap();

        tokio::time::sleep(Duration::from_millis(15)).await;
        turn.event(
            json!({
                "method": "session/update",
                "params": {
                    "sessionId": "s1",
                    "update": {
                        "sessionUpdate": "usage_update",
                        "used": 1500,
                        "size": 1048576,
                        "_meta": {
                            "antigravity": {
                                "turnUsage": {
                                    "inputTokens": 1000,
                                    "cachedReadTokens": 430,
                                    "outputTokens": 70,
                                    "thoughtTokens": 40,
                                    "totalTokens": 1500
                                }
                            }
                        }
                    }
                }
            }),
            &sink,
        )
        .await
        .unwrap();

        tokio::time::sleep(Duration::from_millis(15)).await;
        turn.event(
            json!({
                "method": "session/update",
                "params": {
                    "sessionId": "s1",
                    "update": {
                        "sessionUpdate": "usage_update",
                        "used": 1620,
                        "size": 1048576,
                        "_meta": {
                            "antigravity": {
                                "turnUsage": {
                                    "inputTokens": 1100,
                                    "cachedReadTokens": 400,
                                    "outputTokens": 120,
                                    "thoughtTokens": 60,
                                    "totalTokens": 1620
                                }
                            }
                        }
                    }
                }
            }),
            &sink,
        )
        .await
        .unwrap();

        turn.event(
            json!({
                "id": 3,
                "result": {
                    "stopReason": "end_turn",
                    "usage": {
                        "inputTokens": 1100,
                        "cachedReadTokens": 400,
                        "outputTokens": 120,
                        "thoughtTokens": 60,
                        "totalTokens": 1620
                    }
                }
            }),
            &sink,
        )
        .await
        .unwrap();

        let events = sink.events.lock().await;
        let turn_usages: Vec<_> = events
            .iter()
            .filter_map(|(output, ms)| match output {
                Output::TurnUsage { usage } => Some((usage.tokens.output_tokens, *ms)),
                _ => None,
            })
            .collect();
        assert_eq!(turn_usages.len(), 2);
        assert_eq!(turn_usages[0].0, Some(70));
        assert!(turn_usages[0].1.is_some_and(|ms| ms > 0));
        assert_eq!(turn_usages[1].0, Some(120));
        assert!(
            turn_usages[1]
                .1
                .is_some_and(|ms| ms >= turn_usages[0].1.unwrap())
        );
    }
}
