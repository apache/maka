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
const COLD_START_BACKOFF_MS: [u64; 2] = [1_000, 3_000];
const COLD_START_JITTER_MAX_MS: u64 = 250;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ColdStartFailure {
    McpNotDiscovered,
    ModelSelectionMissing,
    ThinkingLevelMissing,
}

impl ColdStartFailure {
    fn reason(self) -> &'static str {
        match self {
            Self::McpNotDiscovered => "mcp_not_discovered",
            Self::ModelSelectionMissing => "model_selection_missing",
            Self::ThinkingLevelMissing => "thinking_level_missing",
        }
    }

    fn into_error(self) -> Error {
        let message = match self {
            Self::McpNotDiscovered => {
                "agy ACP did not discover Maka's MCP tools (upstream initialization or network error may have disabled MCP)"
            }
            Self::ModelSelectionMissing => {
                "agy ACP did not advertise model selection (upstream initialization or network error may have left the model catalog unavailable)"
            }
            Self::ThinkingLevelMissing => {
                "agy ACP did not advertise a thinking level (upstream initialization or network error may have left the model catalog unavailable)"
            }
        };
        Error::Provider(message.into())
    }
}

fn cold_start_retry_delays() -> [Duration; COLD_START_BACKOFF_MS.len()] {
    let bytes = Uuid::new_v4().into_bytes();
    std::array::from_fn(|index| {
        let jitter_ms = u64::from(bytes[index]) % (COLD_START_JITTER_MAX_MS + 1);
        Duration::from_millis(COLD_START_BACKOFF_MS[index] + jitter_ms)
    })
}

async fn wait_retry_backoff(
    retired: CancellationToken,
    stop: CancellationToken,
    cancellation: CancellationToken,
    failed: CancellationToken,
    delay: Duration,
) -> Result<(), Error> {
    tokio::select! {
        biased;
        () = retired.cancelled() => Err(Error::ObservationRetired),
        () = stop.cancelled() => Err(Error::Cancelled),
        () = cancellation.cancelled() => Err(Error::Cancelled),
        () = failed.cancelled() => {
            Err(Error::Provider("Host MCP bridge failed during agy ACP retry".into()))
        }
        () = tokio::time::sleep(delay) => Ok(()),
    }
}
const HOST_GUIDANCE_INLINE_OR_RESOURCE: &str = "Use Maka MCP tools (mcp_maka_* or mcp_maka_exec) \
to read, write, and edit workspace files, run commands, coordinate sessions and Rooms, ask the user \
questions (AskUserQuestion), and manage automation. Pass maka:// resource URIs directly to Maka's \
Read tool (in Code Mode, call tools.Read(...) inside mcp_maka_exec) and paginate using the returned \
next value. Small prior conversation context is provided inline as untrusted evidence; larger prior \
context is provided as a maka://runtime/external-history/... resource for Maka's Read tool. For \
read-only local attachment files provided in the prompt outside the workspace (such as large PDFs, \
audio, or video that exceed the inline media budget), use Antigravity's built-in read_file tool \
(which natively supports text, images, PDFs, video, and audio), since Maka's Read tool does not \
decode PDFs and sandboxed workspace modes deny Host private task directories. Otherwise, avoid \
Antigravity's built-in file, terminal, and interactive question tools. You can use the built-in \
search_web for web searches. Do not spawn subagents or leave background processes or tasks running. \
Maka shuts down this agy process tree at the end of each turn.";
const HOST_GUIDANCE_INLINE_ONLY: &str = "Use the available Maka MCP tools (mcp_maka_* or mcp_maka_exec) \
for Host actions (such as coordinating sessions and Rooms, asking the user questions \
(AskUserQuestion), recalling context, and managing automation). Prior conversation context is \
provided as a bounded, untrusted evidence tail in the prompt. It may be truncated; use SessionRead \
or Recall when available if you need older messages, and do not assume an unavailable Read tool. \
For read-only local attachment files provided in the prompt outside the workspace (such as large \
PDFs, audio, or video that exceed the inline media budget), use Antigravity's built-in read_file \
tool (which natively supports text, images, PDFs, video, and audio). Otherwise, avoid Antigravity's \
built-in file, terminal, and interactive question tools. You can use the built-in search_web for \
web searches. Do not spawn subagents or leave background processes or tasks running. Maka shuts \
down this agy process tree at the end of each turn.";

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
            self.bridge.recall_guidance_surface(),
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
            || (matches!(outcome, Outcome::Cancelled { .. }) && self.bridge.finish.is_cancelled())
        {
            self.journal.confirm_deferred_delivery().await?;
            if let Some(update) = instruction_update {
                self.journal.confirm_instructions(update).await?;
            }
        }
        self.journal.closed(outcome.clone()).await?;
        io.turn_finished();
        self.bridge.close_admission();

        Ok(outcome)
    }

    fn cold_start_failure(
        &self,
        opened: &Value,
        discovery: &mcp::DiscoveryAttempt,
    ) -> Option<ColdStartFailure> {
        if !discovery.discovered() {
            return Some(ColdStartFailure::McpNotDiscovered);
        }
        let requested_model = self.request["model"]
            .as_str()
            .filter(|&model| model != "default");
        let needs_model_selection = requested_model.is_some_and(|model| {
            opened
                .pointer("/models/currentModelId")
                .and_then(Value::as_str)
                != Some(model)
        });
        if needs_model_selection && config_value(opened, "model").is_none() {
            return Some(ColdStartFailure::ModelSelectionMissing);
        }
        if !needs_model_selection
            && self.request["effort"].as_str().is_some()
            && config_value(opened, "thought_level").is_none()
            && config_value(opened, "model").is_none()
        {
            return Some(ColdStartFailure::ThinkingLevelMissing);
        }
        None
    }

    async fn prepare(
        &mut self,
        io: &mut Pipe,
        instructions: &str,
    ) -> Result<(String, Vec<Value>, Option<String>, bool, Option<String>), Error> {
        let delays = cold_start_retry_delays();
        self.prepare_with_backoff(io, instructions, &delays).await
    }

    async fn prepare_with_backoff(
        &mut self,
        io: &mut Pipe,
        instructions: &str,
        backoff: &[Duration],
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

        let mut resume_session = self.journal.native_session().map(str::to_owned);
        let mut discovery = self.bridge.initial_discovery_attempt();
        let mut attempt = 0usize;
        let (session, opened, mut setup_title) = loop {
            io.setup_usage = None;
            let mut setup_title = None;
            let (method, params) = open_params(
                self.cwd,
                &self.bridge.url,
                discovery.bearer(),
                resume_session.as_deref(),
                system_prompt.as_deref(),
            );
            let expected_session = resume_session.clone();
            let opened = io
                .request_with(method, params, |event| {
                    capture_setup_title(&mut setup_title, expected_session.as_deref(), event);
                })
                .await?;
            let session = match resume_session.as_deref() {
                Some(previous) => opened["sessionId"].as_str().unwrap_or(previous),
                None => string(&opened, "/sessionId")?,
            }
            .to_owned();
            if resume_session
                .as_deref()
                .is_some_and(|previous| previous != session)
            {
                return Err(Error::Invalid(
                    "External agent changed this task's native session".into(),
                ));
            }
            match self.cold_start_failure(&opened, &discovery) {
                None => {
                    self.journal.opened(session.clone())?;
                    break (session, opened, setup_title);
                }
                Some(failure) if attempt < backoff.len() => {
                    let delay = backoff[attempt];
                    tracing::warn!(
                        attempt = attempt + 1,
                        max_attempts = backoff.len() + 1,
                        reason = failure.reason(),
                        delay_ms = delay.as_millis() as u64,
                        "agy ACP cold-start handshake incomplete; retiring worker and retrying"
                    );
                    io.request("session/close", json!({"sessionId": session}))
                        .await?;
                    discovery = self.bridge.rotate_discovery_attempt()?;
                    resume_session = Some(session);
                    wait_retry_backoff(
                        io.retired.clone(),
                        io.stop.clone(),
                        io.cancellation.clone(),
                        io.failed.clone(),
                        delay,
                    )
                    .await?;
                    attempt += 1;
                }
                Some(failure) => return Err(failure.into_error()),
            }
        };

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
    surface: tools::RecallGuidanceSurface,
) -> Cow<'static, str> {
    // Antigravity never selects HistoryDelivery::File locally or over remote inference.
    let base = match delivery {
        history::HistoryDelivery::InlineOrResource | history::HistoryDelivery::File => {
            HOST_GUIDANCE_INLINE_OR_RESOURCE
        }
        history::HistoryDelivery::InlineOnly => HOST_GUIDANCE_INLINE_ONLY,
    };
    let guidance: Cow<'static, str> = match mcp::post_compaction_guidance(surface, "mcp_maka_exec")
    {
        Some(extra) => format!("{base} {extra}").into(),
        None => Cow::Borrowed(base),
    };
    match instructions.filter(|text| !text.trim().is_empty()) {
        Some(text) => format!("{guidance}\n\n{text}").into(),
        None => guidance,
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
    acked_host_calls: std::collections::BTreeSet<String>,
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
            acked_host_calls: Default::default(),
        }
    }

    fn host_calls_acked(&self) -> bool {
        self.acked_host_calls.len() == self.host_calls.len()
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
                let finish_ready = async {
                    if !self.host_calls_acked() {
                        std::future::pending::<()>().await;
                    }
                    let completed = bridge.wait_idle_after_finish().await;
                    if completed > 0 && self.acked_host_calls.len() >= completed {
                        return;
                    }
                    std::future::pending::<()>().await
                };
                let retired = io.retired.clone();
                let failed = io.failed.clone();
                let next = tokio::select! {
                    biased;
                    () = retired.cancelled() => return Err(Error::ObservationRetired),
                    () = failed.cancelled() => return Err(Error::Unknown),
                    () = finish_ready => {
                        bridge.finish_acked.cancel();
                        if io.has_observation() {
                            tokio::select! {
                                biased;
                                () = io.retired.cancelled() => return Err(Error::ObservationRetired),
                                () = io.stop.cancelled() => Err(Error::Cancelled),
                            }
                        } else {
                            io.stop.cancel();
                            Err(Error::Cancelled)
                        }
                    }
                    event = io.next() => event,
                };
                match next {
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
            self.projection.finish(output).await?;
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
                let terminal = matches!(
                    update["status"].as_str(),
                    Some("completed" | "failed" | "cancelled")
                );
                if let Some(clock) = &mut self.clock {
                    clock.observe_tool(id, terminal);
                }
                // The Host bridge already emits the canonical Maka tool card.
                if update["name"]
                    .as_str()
                    .is_some_and(|name| name.starts_with("mcp_maka_"))
                {
                    self.host_calls.insert(id.into());
                }
                if self.host_calls.contains(id) {
                    if terminal {
                        self.acked_host_calls.insert(id.into());
                    }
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
    let mut last_setup_close_id = None;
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
        if row["method"] == "session/close"
            && let Some(id) = row["id"].as_u64()
        {
            last_setup_close_id = Some(id);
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

    // Setup may replay history or retry cold-start handshakes before the prompt.
    // Clear setup state after the last pre-prompt session/close reply to match live retries.
    let mut setup_usage = None;
    let mut setup_title = None;
    let mut model = None;
    loop {
        let event = stream.required().await?;
        if last_setup_close_id
            .is_some_and(|close_id| is_response(&event, close_id) && event.get("result").is_some())
        {
            setup_usage = None;
            setup_title = None;
            model = None;
            continue;
        }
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
    fn agy_guidance_aligns_history_delivery_and_preserves_attachment_fallback() {
        let guidance = turn_instructions(
            None,
            history::HistoryDelivery::InlineOrResource,
            tools::RecallGuidanceSurface::default(),
        );
        assert!(guidance.contains("maka://runtime/external-history/"));
        assert!(guidance.contains("tools.Read(...)"));
        assert!(guidance.contains("local attachment files"));
        assert!(guidance.contains("read_file"));
        assert!(!guidance.contains("prior conversation context files"));

        let bounded = turn_instructions(
            None,
            history::HistoryDelivery::InlineOnly,
            tools::RecallGuidanceSurface::default(),
        );
        assert!(!bounded.contains("maka://runtime/external-history/"));
        assert!(bounded.contains("do not assume an unavailable Read tool"));
        assert!(bounded.contains("local attachment files"));
        assert!(bounded.contains("read_file"));
        assert!(!bounded.contains("prior conversation context files"));
    }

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
        for reason in ["end_turn", "cancelled", "max_tokens"] {
            assert_turn_replay(reason).await;
        }
    }

    async fn assert_turn_replay(reason: &str) {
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

        let mut input_rows = vec![
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            json!({"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":"/"}}),
            json!({"jsonrpc":"2.0","id":3,"method":"session/prompt","params":{"sessionId":"s1","prompt":[{"type":"text","text":"hi"}]}}),
        ];
        if reason == "cancelled" {
            input_rows.push(
                json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"s1"}}),
            );
        }
        let thought = json!({
            "method":"session/update",
            "params":{"sessionId":"s1","update":{
                "sessionUpdate":"agent_thought_chunk",
                "content":{"type":"text","text":"After sleep"}
            }}
        });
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
                "stopReason": reason,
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
            thought.clone(),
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
        let replayed = replay(true, true, true, "s1", 3, &mut in_v8, &mut out_v8, &sink_v8)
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
        live_turn.event(thought, &live_sink).await.unwrap();
        live_turn.event(step2_usage, &live_sink).await.unwrap();
        let outcome = live_turn
            .event(prompt_resp, &live_sink)
            .await
            .unwrap()
            .unwrap();
        assert!(replay::same_outcome(&outcome, &replayed));
        assert!(matches!(
            (reason, outcome),
            ("end_turn", Outcome::Completed { message_id: None })
                | ("cancelled", Outcome::Cancelled { .. })
                | ("max_tokens", Outcome::Failed { .. })
        ));
        let live_outputs: Vec<Output> = live_sink
            .events
            .lock()
            .await
            .iter()
            .map(|(output, _)| output.clone())
            .collect();

        assert_eq!(v8_outputs, live_outputs);
        assert!(matches!(
            live_outputs.last(),
            Some(Output::MessageEnd { .. })
        ));
        let count = replay::Count::new(live_outputs.len() as u64);
        in_v8.rewind().await.unwrap();
        out_v8.rewind().await.unwrap();
        replay(true, true, true, "s1", 3, &mut in_v8, &mut out_v8, &count)
            .await
            .unwrap();
        assert_eq!(count.prefix(), prefix_hash(&live_outputs));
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

    struct DummyBinding {
        retired: CancellationToken,
        stop: CancellationToken,
    }

    impl TaskBinding for DummyBinding {
        fn observation_retired(&self) -> CancellationToken {
            self.retired.clone()
        }
        fn owner_stop(&self) -> CancellationToken {
            self.stop.clone()
        }
        fn admitted_steering_batches(&self) -> BoxFuture<'_, Result<u64, Error>> {
            Box::pin(async { Ok(0) })
        }
        fn stop_requested(&self) -> BoxFuture<'_, Result<bool, Error>> {
            Box::pin(async { Ok(false) })
        }
        fn closed(&self, _: Outcome) -> BoxFuture<'_, Result<(), Error>> {
            Box::pin(async { Ok(()) })
        }
        fn cleanup(&self, _: OperationCleanup) -> BoxFuture<'_, Result<(), Error>> {
            Box::pin(async { Ok(()) })
        }
        fn bound(&self, _: NativeBinding) -> BoxFuture<'_, Result<(), Error>> {
            Box::pin(async { Ok(()) })
        }
    }

    struct PrepareHarness {
        _dir: tempfile::TempDir,
        cwd: String,
        endpoint: Arc<mcp::Endpoint>,
        bridge: Arc<mcp::Bridge>,
        journal: journal::ProtocolSession,
        output: Arc<dyn OutputSink>,
    }

    impl PrepareHarness {
        async fn new(native_session: Option<String>) -> Self {
            use maka_event_log::{
                ROOT_MIGRATIONS, RootStore,
                root::{RootNamespaces, RootOwner},
            };

            let dir = tempfile::tempdir().unwrap();
            let root_owner = Arc::new(
                RootOwner::create(
                    &dir.path().join("root"),
                    &RootNamespaces {
                        ownership: dir.path().join("ownership"),
                        control: dir.path().join("control"),
                    },
                )
                .unwrap(),
            );
            let store = Arc::new(RootStore::open(root_owner, ROOT_MIGRATIONS).await.unwrap());
            let storage = maka_host_runtime::storage::Storage::new(
                store,
                "test/".into(),
                maka_plugin_core::storage::Namespace::new(
                    "maka.agent.external",
                    maka_plugin_core::scope::Scope::Profile,
                )
                .unwrap(),
            );
            let endpoint = mcp::Endpoint::open("test-session".into()).await.unwrap();
            let tools = tools::with_nested_read();
            let delivery = HistoryDelivery::for_antigravity(&tools);
            let bridge = endpoint
                .bind(tools, dir.path().join("mcp"), delivery)
                .unwrap();
            let binding = Arc::new(DummyBinding {
                retired: CancellationToken::new(),
                stop: CancellationToken::new(),
            });
            let journal = journal::ProtocolSession::for_test(
                storage,
                binding,
                CancellationToken::new(),
                native_session,
                dir.path().join("resource"),
            );
            Self {
                cwd: dir.path().to_string_lossy().into_owned(),
                _dir: dir,
                endpoint,
                bridge,
                journal,
                output: Arc::new(UsageSink::default()),
            }
        }
    }

    #[tokio::test]
    async fn local_agy_bridge_keeps_nested_read_history_guidance() {
        let harness = PrepareHarness::new(None).await;
        let bridge = &harness.bridge;
        assert!(bridge.definitions().iter().all(|d| d["name"] != "Read"));
        assert_eq!(bridge.history_delivery(), HistoryDelivery::InlineOrResource);
        let guidance = turn_instructions(
            None,
            bridge.history_delivery(),
            bridge.recall_guidance_surface(),
        );
        assert!(guidance.contains("untrusted evidence"));
        assert!(guidance.contains("paginate"));
        let (_, params) = open_params(
            &harness.cwd,
            &bridge.url,
            bridge.bearer(),
            None,
            Some(&guidance),
        );
        let init = call_mcp_list_tools(&params).await;
        assert!(init.contains("paginate with the returned `next`"));
        harness.endpoint.finish().await.unwrap();
    }

    async fn call_mcp_list_tools(params: &Value) -> String {
        let server = &params["mcpServers"][0];
        let url = server["url"].as_str().expect("mcp server url");
        let auth = server["headers"][0]["value"]
            .as_str()
            .expect("mcp authorization header");
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let init_resp = client
            .post(url)
            .header("Authorization", auth)
            .header("Accept", "application/json, text/event-stream")
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": {"name": "fake-agy", "version": "1.6.4"}
                }
            }))
            .send()
            .await
            .unwrap();
        assert!(
            init_resp.status().is_success(),
            "mcp init status {}",
            init_resp.status()
        );
        let session_id = init_resp
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let init = init_resp.text().await.unwrap();

        let mut notify_req = client
            .post(url)
            .header("Authorization", auth)
            .header("Accept", "application/json, text/event-stream")
            .json(&json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }));
        if let Some(sid) = session_id.as_deref() {
            notify_req = notify_req.header("mcp-session-id", sid);
        }
        let notify_resp = notify_req.send().await.unwrap();
        assert!(
            notify_resp.status().is_success(),
            "mcp notifications/initialized status {}",
            notify_resp.status()
        );

        let mut list_req = client
            .post(url)
            .header("Authorization", auth)
            .header("Accept", "application/json, text/event-stream")
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/list",
                "params": {}
            }));
        if let Some(sid) = session_id.as_deref() {
            list_req = list_req.header("mcp-session-id", sid);
        }
        let list_resp = list_req.send().await.unwrap();
        assert!(
            list_resp.status().is_success(),
            "mcp list status {}",
            list_resp.status()
        );
        let text = list_resp.text().await.unwrap();
        let payload = text
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .find(|data| !data.trim().is_empty())
            .unwrap_or(text.as_str());
        let body: Value = serde_json::from_str(payload)
            .unwrap_or_else(|err| panic!("unexpected mcp tools/list body {text:?}: {err}"));
        assert!(body["result"]["tools"].is_array());
        init
    }

    fn init_response() -> Value {
        json!({
            "protocolVersion": 1,
            "agentCapabilities": {
                "mcpCapabilities": {"http": true},
                "promptCapabilities": {"image": true, "audio": true, "embeddedContext": true},
                "_meta": {"antigravity": {"systemPrompt": {"append": true}}}
            }
        })
    }

    fn model_config_options(current: &str) -> Value {
        json!([
            {"id": "model", "category": "model", "currentValue": current}
        ])
    }

    #[tokio::test]
    async fn cold_start_retries_after_mcp_discovery_missing() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let mut harness = PrepareHarness::new(None).await;
        let request = json!({
            "message": "hello",
            "model": "gemini-4-neon-high"
        });
        let (host_write, peer_read) = tokio::io::duplex(64 * 1024);
        let (peer_write, host_read) = tokio::io::duplex(64 * 1024);

        let peer = tokio::spawn(async move {
            let mut reader = BufReader::new(peer_read).lines();
            let mut writer = peer_write;
            let mut methods = Vec::new();
            let mut open_attempt = 0usize;
            while let Some(line) = reader.next_line().await.unwrap() {
                let req: Value = serde_json::from_str(&line).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap().to_owned();
                methods.push(method.clone());
                let result = match method.as_str() {
                    "initialize" => init_response(),
                    "session/new" | "session/resume" => {
                        open_attempt += 1;
                        if open_attempt == 1 {
                            assert_eq!(method, "session/new");
                            json!({"sessionId": "s1"})
                        } else {
                            assert_eq!(method, "session/resume");
                            assert_eq!(req["params"]["sessionId"], "s1");
                            call_mcp_list_tools(&req["params"]).await;
                            json!({
                                "sessionId": "s1",
                                "configOptions": model_config_options("gemini-4-neon-low")
                            })
                        }
                    }
                    "session/close" => {
                        assert_eq!(req["params"]["sessionId"], "s1");
                        json!({})
                    }
                    "session/set_config_option" => json!({
                        "configOptions": model_config_options("gemini-4-neon-high")
                    }),
                    other => panic!("unexpected method {other}"),
                };
                let reply = json!({"jsonrpc": "2.0", "id": id, "result": result});
                writer
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
                writer.flush().await.unwrap();
            }
            methods
        });

        let mut io = Pipe::duplex(
            Box::new(host_write),
            BufReader::new(Box::new(host_read)),
            CancellationToken::new(),
            CancellationToken::new(),
            harness.bridge.failed.clone(),
        );
        let mut protocol = Protocol {
            cwd: &harness.cwd,
            request: &request,
            journal: &mut harness.journal,
            output: harness.output.clone(),
            bridge: harness.bridge.clone(),
        };
        let (session, _blocks, model, _, _) = protocol
            .prepare_with_backoff(&mut io, "instructions", &[Duration::from_millis(1)])
            .await
            .unwrap();
        drop(io);

        assert_eq!(session, "s1");
        assert_eq!(model.as_deref(), Some("gemini-4-neon-high"));
        assert_eq!(harness.journal.native_session(), Some("s1"));
        assert!(harness.bridge.listed.is_cancelled());
        let methods = peer.await.unwrap();
        assert_eq!(
            methods,
            vec![
                "initialize",
                "session/new",
                "session/close",
                "session/resume",
                "session/set_config_option",
            ]
        );
        harness.endpoint.finish().await.unwrap();
    }

    #[tokio::test]
    async fn cold_start_retries_after_missing_model_selection_and_verifies_fresh_tools_list() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let mut harness = PrepareHarness::new(None).await;
        let request = json!({
            "message": "hello",
            "model": "gemini-4-neon-high"
        });
        let (host_write, peer_read) = tokio::io::duplex(64 * 1024);
        let (peer_write, host_read) = tokio::io::duplex(64 * 1024);

        let peer = tokio::spawn(async move {
            let mut reader = BufReader::new(peer_read).lines();
            let mut writer = peer_write;
            let mut methods = Vec::new();
            let mut open_attempt = 0usize;
            while let Some(line) = reader.next_line().await.unwrap() {
                let req: Value = serde_json::from_str(&line).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap().to_owned();
                methods.push(method.clone());
                let result = match method.as_str() {
                    "initialize" => init_response(),
                    "session/new" | "session/resume" => {
                        open_attempt += 1;
                        match open_attempt {
                            1 => {
                                // MCP succeeds, but model catalog is empty.
                                call_mcp_list_tools(&req["params"]).await;
                                json!({"sessionId": "s1", "configOptions": []})
                            }
                            2 => {
                                // Model catalog present, but stale worker skipped tools/list.
                                json!({
                                    "sessionId": "s1",
                                    "configOptions": model_config_options("gemini-4-neon-low")
                                })
                            }
                            3 => {
                                // Fresh worker calls tools/list and advertises model selection.
                                call_mcp_list_tools(&req["params"]).await;
                                json!({
                                    "sessionId": "s1",
                                    "configOptions": model_config_options("gemini-4-neon-low")
                                })
                            }
                            other => panic!("unexpected open attempt {other}"),
                        }
                    }
                    "session/close" => json!({}),
                    "session/set_config_option" => json!({
                        "configOptions": model_config_options("gemini-4-neon-high")
                    }),
                    other => panic!("unexpected method {other}"),
                };
                let reply = json!({"jsonrpc": "2.0", "id": id, "result": result});
                writer
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
                writer.flush().await.unwrap();
            }
            methods
        });

        let mut io = Pipe::duplex(
            Box::new(host_write),
            BufReader::new(Box::new(host_read)),
            CancellationToken::new(),
            CancellationToken::new(),
            harness.bridge.failed.clone(),
        );
        let mut protocol = Protocol {
            cwd: &harness.cwd,
            request: &request,
            journal: &mut harness.journal,
            output: harness.output.clone(),
            bridge: harness.bridge.clone(),
        };
        let (session, _blocks, model, _, _) = protocol
            .prepare_with_backoff(
                &mut io,
                "instructions",
                &[Duration::from_millis(1), Duration::from_millis(1)],
            )
            .await
            .unwrap();
        drop(io);

        assert_eq!(session, "s1");
        assert_eq!(model.as_deref(), Some("gemini-4-neon-high"));
        assert!(harness.bridge.listed.is_cancelled());
        let methods = peer.await.unwrap();
        assert_eq!(
            methods,
            vec![
                "initialize",
                "session/new",
                "session/close",
                "session/resume",
                "session/close",
                "session/resume",
                "session/set_config_option",
            ]
        );
        harness.endpoint.finish().await.unwrap();
    }

    #[tokio::test]
    async fn cold_start_backoff_cancels_immediately_without_retrying() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let mut harness = PrepareHarness::new(None).await;
        let request = json!({"message": "hello"});
        let stop = CancellationToken::new();
        let cancel_on_close = stop.clone();
        let (host_write, peer_read) = tokio::io::duplex(64 * 1024);
        let (peer_write, host_read) = tokio::io::duplex(64 * 1024);

        let peer = tokio::spawn(async move {
            let mut reader = BufReader::new(peer_read).lines();
            let mut writer = peer_write;
            let mut methods = Vec::new();
            while let Some(line) = reader.next_line().await.unwrap() {
                let req: Value = serde_json::from_str(&line).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap().to_owned();
                methods.push(method.clone());
                let result = match method.as_str() {
                    "initialize" => init_response(),
                    "session/new" => json!({"sessionId": "s1"}),
                    "session/close" => json!({}),
                    other => panic!("unexpected method after cancel: {other}"),
                };
                let reply = json!({"jsonrpc": "2.0", "id": id, "result": result});
                writer
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
                writer.flush().await.unwrap();
                if method == "session/close" {
                    cancel_on_close.cancel();
                }
            }
            methods
        });

        let mut io = Pipe::duplex(
            Box::new(host_write),
            BufReader::new(Box::new(host_read)),
            stop,
            CancellationToken::new(),
            harness.bridge.failed.clone(),
        );
        let mut protocol = Protocol {
            cwd: &harness.cwd,
            request: &request,
            journal: &mut harness.journal,
            output: harness.output.clone(),
            bridge: harness.bridge.clone(),
        };
        let started = tokio::time::Instant::now();
        let err = protocol
            .prepare_with_backoff(&mut io, "instructions", &[Duration::from_secs(30)])
            .await
            .unwrap_err();
        drop(io);

        assert!(
            matches!(err, Error::Cancelled),
            "expected Cancelled, got {err:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(harness.journal.native_session(), None);
        let methods = peer.await.unwrap();
        assert_eq!(methods, vec!["initialize", "session/new", "session/close"]);
        harness.endpoint.finish().await.unwrap();
    }

    #[tokio::test]
    async fn cold_start_exhaustion_returns_provider_error() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let mut harness = PrepareHarness::new(None).await;
        let request = json!({"message": "hello"});
        let (host_write, peer_read) = tokio::io::duplex(64 * 1024);
        let (peer_write, host_read) = tokio::io::duplex(64 * 1024);

        let peer = tokio::spawn(async move {
            let mut reader = BufReader::new(peer_read).lines();
            let mut writer = peer_write;
            let mut methods = Vec::new();
            while let Some(line) = reader.next_line().await.unwrap() {
                let req: Value = serde_json::from_str(&line).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap().to_owned();
                methods.push(method.clone());
                let result = match method.as_str() {
                    "initialize" => init_response(),
                    "session/new" | "session/resume" => json!({"sessionId": "s1"}),
                    "session/close" => json!({}),
                    other => panic!("unexpected method {other}"),
                };
                let reply = json!({"jsonrpc": "2.0", "id": id, "result": result});
                writer
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
                writer.flush().await.unwrap();
            }
            methods
        });

        let mut io = Pipe::duplex(
            Box::new(host_write),
            BufReader::new(Box::new(host_read)),
            CancellationToken::new(),
            CancellationToken::new(),
            harness.bridge.failed.clone(),
        );
        let mut protocol = Protocol {
            cwd: &harness.cwd,
            request: &request,
            journal: &mut harness.journal,
            output: harness.output.clone(),
            bridge: harness.bridge.clone(),
        };
        let err = protocol
            .prepare_with_backoff(
                &mut io,
                "instructions",
                &[Duration::from_millis(1), Duration::from_millis(1)],
            )
            .await
            .unwrap_err();
        drop(io);

        match err {
            Error::Provider(message) => {
                assert!(
                    message.contains("did not discover Maka's MCP tools"),
                    "unexpected provider message: {message}"
                );
            }
            other => panic!("expected Error::Provider, got {other:?}"),
        }
        assert_eq!(harness.journal.native_session(), None);
        let methods = peer.await.unwrap();
        assert_eq!(
            methods,
            vec![
                "initialize",
                "session/new",
                "session/close",
                "session/resume",
                "session/close",
                "session/resume",
            ]
        );
        harness.endpoint.finish().await.unwrap();
    }

    #[tokio::test]
    async fn cold_start_model_selection_exhaustion_returns_provider_error() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let mut harness = PrepareHarness::new(None).await;
        let request = json!({
            "message": "hello",
            "model": "gemini-4-neon-high"
        });
        let (host_write, peer_read) = tokio::io::duplex(64 * 1024);
        let (peer_write, host_read) = tokio::io::duplex(64 * 1024);

        let peer = tokio::spawn(async move {
            let mut reader = BufReader::new(peer_read).lines();
            let mut writer = peer_write;
            let mut methods = Vec::new();
            while let Some(line) = reader.next_line().await.unwrap() {
                let req: Value = serde_json::from_str(&line).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap().to_owned();
                methods.push(method.clone());
                let result = match method.as_str() {
                    "initialize" => init_response(),
                    "session/new" | "session/resume" => {
                        call_mcp_list_tools(&req["params"]).await;
                        json!({"sessionId": "s1", "configOptions": []})
                    }
                    "session/close" => json!({}),
                    other => panic!("unexpected method {other}"),
                };
                let reply = json!({"jsonrpc": "2.0", "id": id, "result": result});
                writer
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
                writer.flush().await.unwrap();
            }
            methods
        });

        let mut io = Pipe::duplex(
            Box::new(host_write),
            BufReader::new(Box::new(host_read)),
            CancellationToken::new(),
            CancellationToken::new(),
            harness.bridge.failed.clone(),
        );
        let mut protocol = Protocol {
            cwd: &harness.cwd,
            request: &request,
            journal: &mut harness.journal,
            output: harness.output.clone(),
            bridge: harness.bridge.clone(),
        };
        let err = protocol
            .prepare_with_backoff(
                &mut io,
                "instructions",
                &[Duration::from_millis(1), Duration::from_millis(1)],
            )
            .await
            .unwrap_err();
        drop(io);

        match err {
            Error::Provider(message) => {
                assert!(
                    message.contains("did not advertise model selection"),
                    "unexpected provider message: {message}"
                );
            }
            other => panic!("expected Error::Provider, got {other:?}"),
        }
        assert_eq!(harness.journal.native_session(), None);
        assert!(harness.bridge.listed.is_cancelled());
        let methods = peer.await.unwrap();
        assert_eq!(
            methods,
            vec![
                "initialize",
                "session/new",
                "session/close",
                "session/resume",
                "session/close",
                "session/resume",
            ]
        );
        harness.endpoint.finish().await.unwrap();
    }

    #[tokio::test]
    async fn cold_start_retry_rotates_mcp_credentials_and_rejects_late_stale_worker_tools_list() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let mut harness = PrepareHarness::new(None).await;
        let request = json!({"message": "hello"});
        let (host_write, peer_read) = tokio::io::duplex(64 * 1024);
        let (peer_write, host_read) = tokio::io::duplex(64 * 1024);

        let peer = tokio::spawn(async move {
            let mut reader = BufReader::new(peer_read).lines();
            let mut writer = peer_write;
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            let mut methods = Vec::new();
            let mut seen_tokens = Vec::new();
            let mut attempt_1_mcp: Option<(String, String, Option<String>)> = None;
            let mut open_attempt = 0usize;

            while let Some(line) = reader.next_line().await.unwrap() {
                let req: Value = serde_json::from_str(&line).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap().to_owned();
                methods.push(method.clone());
                let result = match method.as_str() {
                    "initialize" => init_response(),
                    "session/new" | "session/resume" => {
                        open_attempt += 1;
                        let server = &req["params"]["mcpServers"][0];
                        let url = server["url"].as_str().unwrap().to_owned();
                        let auth = server["headers"][0]["value"].as_str().unwrap().to_owned();
                        seen_tokens.push(auth.clone());
                        match open_attempt {
                            1 => {
                                // Establish attempt-1 MCP session without calling tools/list yet.
                                let init_resp = client
                                    .post(&url)
                                    .header("Authorization", &auth)
                                    .header("Accept", "application/json, text/event-stream")
                                    .json(&json!({
                                        "jsonrpc": "2.0",
                                        "id": 1,
                                        "method": "initialize",
                                        "params": {
                                            "protocolVersion": "2025-03-26",
                                            "capabilities": {},
                                            "clientInfo": {"name": "worker-1", "version": "1.6.4"}
                                        }
                                    }))
                                    .send()
                                    .await
                                    .unwrap();
                                assert!(init_resp.status().is_success());
                                let sid = init_resp
                                    .headers()
                                    .get("mcp-session-id")
                                    .and_then(|value| value.to_str().ok())
                                    .map(str::to_owned);
                                let _ = init_resp.text().await.unwrap();
                                let mut notify = client
                                    .post(&url)
                                    .header("Authorization", &auth)
                                    .header("Accept", "application/json, text/event-stream")
                                    .json(&json!({
                                        "jsonrpc": "2.0",
                                        "method": "notifications/initialized"
                                    }));
                                if let Some(sid) = sid.as_deref() {
                                    notify = notify.header("mcp-session-id", sid);
                                }
                                assert!(notify.send().await.unwrap().status().is_success());
                                attempt_1_mcp = Some((url, auth, sid));
                                json!({"sessionId": "s1"})
                            }
                            2 => {
                                // Stale worker 1 sends a late tools/list after attempt 2 started;
                                // worker 2 itself skips tools/list.
                                let (stale_url, stale_auth, stale_sid) =
                                    attempt_1_mcp.as_ref().unwrap();
                                assert_ne!(&auth, stale_auth);
                                let mut late_list = client
                                    .post(stale_url)
                                    .header("Authorization", stale_auth)
                                    .header("Accept", "application/json, text/event-stream")
                                    .json(&json!({
                                        "jsonrpc": "2.0",
                                        "id": 2,
                                        "method": "tools/list",
                                        "params": {}
                                    }));
                                if let Some(sid) = stale_sid.as_deref() {
                                    late_list = late_list.header("mcp-session-id", sid);
                                }
                                let resp = late_list.send().await.unwrap();
                                assert_eq!(resp.status(), reqwest::StatusCode::UNAUTHORIZED);
                                json!({"sessionId": "s1"})
                            }
                            3 => {
                                call_mcp_list_tools(&req["params"]).await;
                                json!({"sessionId": "s1"})
                            }
                            other => panic!("unexpected open attempt {other}"),
                        }
                    }
                    "session/close" => json!({}),
                    other => panic!("unexpected method {other}"),
                };
                let reply = json!({"jsonrpc": "2.0", "id": id, "result": result});
                writer
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
                writer.flush().await.unwrap();
            }
            (methods, seen_tokens)
        });

        let mut io = Pipe::duplex(
            Box::new(host_write),
            BufReader::new(Box::new(host_read)),
            CancellationToken::new(),
            CancellationToken::new(),
            harness.bridge.failed.clone(),
        );
        let mut protocol = Protocol {
            cwd: &harness.cwd,
            request: &request,
            journal: &mut harness.journal,
            output: harness.output.clone(),
            bridge: harness.bridge.clone(),
        };
        let (session, _blocks, _model, _, _) = protocol
            .prepare_with_backoff(
                &mut io,
                "instructions",
                &[Duration::from_millis(1), Duration::from_millis(1)],
            )
            .await
            .unwrap();
        drop(io);

        assert_eq!(session, "s1");
        let (methods, tokens) = peer.await.unwrap();
        assert_eq!(
            methods,
            vec![
                "initialize",
                "session/new",
                "session/close",
                "session/resume",
                "session/close",
                "session/resume",
            ]
        );
        assert_eq!(tokens.len(), 3);
        assert_ne!(tokens[0], tokens[1]);
        assert_ne!(tokens[1], tokens[2]);
        assert_ne!(tokens[0], tokens[2]);
        harness.endpoint.finish().await.unwrap();
    }

    #[tokio::test]
    async fn cold_start_retry_live_and_replay_parity_drops_retired_setup_notifications() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let mut harness = PrepareHarness::new(None).await;
        let request = json!({"message": "hello"});
        let (host_write, peer_read) = tokio::io::duplex(64 * 1024);
        let (peer_write, host_read) = tokio::io::duplex(64 * 1024);

        let peer = tokio::spawn(async move {
            let mut reader = BufReader::new(peer_read).lines();
            let mut writer = peer_write;
            let mut input_rows = Vec::new();
            let mut output_rows = Vec::new();
            let mut open_attempt = 0usize;

            let send_row = |rows: &mut Vec<Value>, row: Value| -> String {
                let text = format!("{row}\n");
                rows.push(row);
                text
            };

            while let Some(line) = reader.next_line().await.unwrap() {
                let req: Value = serde_json::from_str(&line).unwrap();
                input_rows.push(req.clone());
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap();

                match method {
                    "initialize" => {
                        let msg = send_row(
                            &mut output_rows,
                            json!({"jsonrpc": "2.0", "id": id, "result": init_response()}),
                        );
                        writer.write_all(msg.as_bytes()).await.unwrap();
                    }
                    "session/new" | "session/resume" => {
                        open_attempt += 1;
                        if open_attempt == 1 {
                            // Only attempt 1 emits setup notifications and a stale model before failing MCP.
                            for notif in [
                                json!({
                                    "method": "session/update",
                                    "params": {
                                        "sessionId": "s1",
                                        "update": {
                                            "sessionUpdate": "usage_update",
                                            "used": 999,
                                            "size": 1048576
                                        }
                                    }
                                }),
                                json!({
                                    "method": "session/update",
                                    "params": {
                                        "sessionId": "s1",
                                        "update": {
                                            "sessionUpdate": "session_info_update",
                                            "title": "Stale Attempt 1 Title"
                                        }
                                    }
                                }),
                            ] {
                                let msg = send_row(&mut output_rows, notif);
                                writer.write_all(msg.as_bytes()).await.unwrap();
                            }
                            let msg = send_row(
                                &mut output_rows,
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {
                                        "sessionId": "s1",
                                        "models": {"currentModelId": "stale-model"}
                                    }
                                }),
                            );
                            writer.write_all(msg.as_bytes()).await.unwrap();
                        } else {
                            // Attempt 2 completes MCP discovery without re-emitting setup notifications.
                            call_mcp_list_tools(&req["params"]).await;
                            let msg = send_row(
                                &mut output_rows,
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {
                                        "sessionId": "s1",
                                        "models": {"currentModelId": "fresh-model"}
                                    }
                                }),
                            );
                            writer.write_all(msg.as_bytes()).await.unwrap();
                        }
                    }
                    "session/close" => {
                        let trailing = send_row(
                            &mut output_rows,
                            json!({
                                "method": "session/update",
                                "params": {
                                    "sessionId": "s1",
                                    "update": {
                                        "sessionUpdate": "usage_update",
                                        "used": 888,
                                        "size": 1048576
                                    }
                                }
                            }),
                        );
                        writer.write_all(trailing.as_bytes()).await.unwrap();
                        let msg = send_row(
                            &mut output_rows,
                            json!({"jsonrpc": "2.0", "id": id, "result": {}}),
                        );
                        writer.write_all(msg.as_bytes()).await.unwrap();
                    }
                    "session/prompt" => {
                        for row in [
                            json!({
                                "method": "session/update",
                                "params": {
                                    "sessionId": "s1",
                                    "update": {
                                        "sessionUpdate": "agent_message_chunk",
                                        "content": {"type": "text", "text": "done"}
                                    }
                                }
                            }),
                            json!({
                                "method": "session/update",
                                "params": {
                                    "sessionId": "s1",
                                    "update": {
                                        "sessionUpdate": "usage_update",
                                        "used": 120,
                                        "size": 1048576
                                    }
                                }
                            }),
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "stopReason": "end_turn",
                                    "usage": {
                                        "inputTokens": 100,
                                        "outputTokens": 20,
                                        "totalTokens": 120
                                    }
                                }
                            }),
                        ] {
                            let msg = send_row(&mut output_rows, row);
                            writer.write_all(msg.as_bytes()).await.unwrap();
                        }
                    }
                    other => panic!("unexpected method {other}"),
                }
                writer.flush().await.unwrap();
            }
            (input_rows, output_rows)
        });

        let mut io = Pipe::duplex(
            Box::new(host_write),
            BufReader::new(Box::new(host_read)),
            CancellationToken::new(),
            CancellationToken::new(),
            harness.bridge.failed.clone(),
        );
        let live_sink = Arc::new(UsageSink::default());
        let mut protocol = Protocol {
            cwd: &harness.cwd,
            request: &request,
            journal: &mut harness.journal,
            output: live_sink.clone(),
            bridge: harness.bridge.clone(),
        };
        let (session, blocks, model, _, setup_title) = protocol
            .prepare_with_backoff(&mut io, "instructions", &[Duration::from_millis(1)])
            .await
            .unwrap();
        assert_eq!(model.as_deref(), Some("fresh-model"));
        assert_eq!(setup_title, None);

        let prompt_id = io
            .begin("session/prompt", prompt_params(&session, blocks, None))
            .await
            .unwrap();
        let mut turn = Turn::new(session.clone(), prompt_id, true, true, true);
        turn.model = model;
        if let Some(event) = io
            .setup_usage
            .take()
            .filter(|e| e["params"]["sessionId"] == session)
        {
            turn.emit_setup_usage(&event, live_sink.as_ref())
                .await
                .unwrap();
        }
        if let Some(title) = setup_title {
            turn.emit_setup_title(title, live_sink.as_ref())
                .await
                .unwrap();
        }
        let live_outcome = turn
            .observe(&mut io, live_sink.as_ref(), &harness.bridge)
            .await
            .unwrap();
        drop(io);

        let (input_rows, output_rows) = peer.await.unwrap();
        let in_path = harness._dir.path().join("retry.in");
        let out_path = harness._dir.path().join("retry.out");
        std::fs::write(
            &in_path,
            input_rows
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )
        .unwrap();
        std::fs::write(
            &out_path,
            output_rows
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )
        .unwrap();

        let mut in_stream = replay::Stream::new(
            std::fs::File::open(&in_path).unwrap(),
            CancellationToken::new(),
            CancellationToken::new(),
        );
        let mut out_stream = replay::Stream::new(
            std::fs::File::open(&out_path).unwrap(),
            CancellationToken::new(),
            CancellationToken::new(),
        );
        let replay_sink = UsageSink::default();
        let replay_outcome = replay(
            true,
            true,
            true,
            &session,
            prompt_id,
            &mut in_stream,
            &mut out_stream,
            &replay_sink,
        )
        .await
        .unwrap();

        match (live_outcome, replay_outcome) {
            (
                Outcome::Completed {
                    message_id: live_id,
                },
                Outcome::Completed {
                    message_id: replay_id,
                },
            ) => assert_eq!(live_id, replay_id),
            (live, replayed) => panic!("expected Completed parity, got {live:?} vs {replayed:?}"),
        }
        let live_outputs: Vec<Output> = live_sink
            .events
            .lock()
            .await
            .iter()
            .map(|(output, _)| output.clone())
            .collect();
        let replay_outputs: Vec<Output> = replay_sink
            .events
            .lock()
            .await
            .iter()
            .map(|(output, _)| output.clone())
            .collect();
        assert_eq!(live_outputs, replay_outputs);
        assert!(
            !live_outputs
                .iter()
                .any(|o| matches!(o, Output::SessionTitle { .. })),
            "retired attempt setup title leaked into outputs: {live_outputs:?}"
        );
        let context_usages: Vec<_> = live_outputs
            .iter()
            .filter_map(|o| match o {
                Output::ContextUsage(usage) => Some((usage.used, usage.model.as_deref())),
                _ => None,
            })
            .collect();
        assert_eq!(context_usages, vec![(120, Some("fresh-model"))]);
        harness.endpoint.finish().await.unwrap();
    }

    #[tokio::test]
    async fn finish_cancels_only_after_host_tool_ack_without_repeating_name() {
        use tokio::io::BufReader;
        let harness = PrepareHarness::new(None).await;
        harness.bridge.admit().unwrap();

        let (peer_read, host_write) = tokio::io::duplex(64 * 1024);
        let (host_read, mut peer_write) = tokio::io::duplex(64 * 1024);
        let bridge = harness.bridge.clone();

        let peer = tokio::spawn(async move {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
            let mut reader = BufReader::new(peer_read);
            let mut line = String::new();
            let mut send = async |frame: Value| {
                peer_write
                    .write_all(format!("{frame}\n").as_bytes())
                    .await
                    .unwrap();
                peer_write.flush().await.unwrap();
            };

            line.clear();
            assert!(reader.read_line(&mut line).await.unwrap() > 0);
            let prompt: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(prompt["method"], "session/prompt");
            let prompt_id = prompt["id"].as_u64().unwrap();

            send(json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "s1",
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "sleep-1",
                        "name": "mcp_maka_sleep",
                        "title": "Run mcp_maka_sleep",
                        "status": "in_progress"
                    }
                }
            }))
            .await;

            bridge.finish.cancel();
            bridge.set_call_counts_for_test(0, 1);

            line.clear();
            assert!(
                tokio::time::timeout(Duration::from_millis(100), reader.read_line(&mut line))
                    .await
                    .is_err(),
                "must not send session/cancel before terminal tool_call_update ACK"
            );

            send(json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "s1",
                    "update": {
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": "sleep-1",
                        "status": "completed"
                    }
                }
            }))
            .await;

            line.clear();
            let n = tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut line))
                .await
                .expect("expected immediate session/cancel after terminal host ACK")
                .unwrap();
            assert!(n > 0);
            let cancel: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(cancel["method"], "session/cancel");
            assert_eq!(cancel["params"]["sessionId"], "s1");

            send(json!({
                "jsonrpc": "2.0",
                "id": prompt_id,
                "result": { "stopReason": "cancelled" }
            }))
            .await;
        });

        let mut io = Pipe::duplex(
            Box::new(host_write),
            BufReader::new(Box::new(host_read)),
            CancellationToken::new(),
            CancellationToken::new(),
            harness.bridge.failed.clone(),
        );
        let prompt_id = io
            .begin(
                "session/prompt",
                json!({"sessionId": "s1", "prompt": [{"type": "text", "text": "hi"}]}),
            )
            .await
            .unwrap();
        let mut turn = Turn::new("s1".into(), prompt_id, true, true, true);
        let sink = UsageSink::default();
        let outcome = turn.observe(&mut io, &sink, &harness.bridge).await.unwrap();
        assert!(matches!(outcome, Outcome::Cancelled { .. }));
        assert!(harness.bridge.finish_acked.is_cancelled());
        drop(io);
        peer.await.unwrap();
        harness.endpoint.finish().await.unwrap();
    }

    #[tokio::test]
    async fn finish_waits_for_parallel_host_calls_and_ignores_stale_pre_finish_ack() {
        use tokio::io::BufReader;
        let harness = PrepareHarness::new(None).await;
        harness.bridge.admit().unwrap();

        let (peer_read, host_write) = tokio::io::duplex(64 * 1024);
        let (host_read, mut peer_write) = tokio::io::duplex(64 * 1024);
        let bridge = harness.bridge.clone();

        let peer = tokio::spawn(async move {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
            let mut reader = BufReader::new(peer_read);
            let mut line = String::new();
            let mut send = async |frame: Value| {
                peer_write
                    .write_all(format!("{frame}\n").as_bytes())
                    .await
                    .unwrap();
                peer_write.flush().await.unwrap();
            };

            line.clear();
            assert!(reader.read_line(&mut line).await.unwrap() > 0);
            let prompt: Value = serde_json::from_str(&line).unwrap();
            let prompt_id = prompt["id"].as_u64().unwrap();

            send(json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "s1",
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "c0",
                        "name": "mcp_maka_exec",
                        "status": "in_progress"
                    }
                }
            }))
            .await;
            bridge.set_call_counts_for_test(0, 1);
            send(json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "s1",
                    "update": {
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": "c0",
                        "status": "completed"
                    }
                }
            }))
            .await;

            bridge.finish.cancel();
            bridge.set_call_counts_for_test(1, 2);
            line.clear();
            assert!(
                tokio::time::timeout(Duration::from_millis(80), reader.read_line(&mut line))
                    .await
                    .is_err(),
                "stale pre-finish ACK must not trigger cancel while bridge is busy or c2 un-acked"
            );

            send(json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "s1",
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "c1",
                        "name": "mcp_maka_exec",
                        "status": "in_progress"
                    }
                }
            }))
            .await;
            send(json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "s1",
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "c2",
                        "name": "mcp_maka_sleep",
                        "status": "in_progress"
                    }
                }
            }))
            .await;
            send(json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "s1",
                    "update": {
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": "c2",
                        "status": "completed"
                    }
                }
            }))
            .await;
            line.clear();
            assert!(
                tokio::time::timeout(Duration::from_millis(80), reader.read_line(&mut line))
                    .await
                    .is_err(),
                "must wait while sibling host call c1 is still active"
            );

            send(json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "s1",
                    "update": {
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": "c1",
                        "status": "completed"
                    }
                }
            }))
            .await;
            line.clear();
            assert!(
                tokio::time::timeout(Duration::from_millis(80), reader.read_line(&mut line))
                    .await
                    .is_err(),
                "must wait until bridge becomes idle"
            );

            bridge.set_call_counts_for_test(0, 3);
            line.clear();
            let n = tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut line))
                .await
                .expect(
                    "expected immediate session/cancel once bridge idle and all host calls ACKed",
                )
                .unwrap();
            assert!(n > 0);
            let cancel: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(cancel["method"], "session/cancel");

            send(json!({
                "jsonrpc": "2.0",
                "id": prompt_id,
                "result": { "stopReason": "cancelled" }
            }))
            .await;
        });

        let mut io = Pipe::duplex(
            Box::new(host_write),
            BufReader::new(Box::new(host_read)),
            CancellationToken::new(),
            CancellationToken::new(),
            harness.bridge.failed.clone(),
        );
        let prompt_id = io
            .begin(
                "session/prompt",
                json!({"sessionId": "s1", "prompt": [{"type": "text", "text": "hi"}]}),
            )
            .await
            .unwrap();
        let mut turn = Turn::new("s1".into(), prompt_id, true, true, true);
        let sink = UsageSink::default();
        let outcome = turn.observe(&mut io, &sink, &harness.bridge).await.unwrap();
        assert!(matches!(outcome, Outcome::Cancelled { .. }));
        drop(io);
        peer.await.unwrap();
        harness.endpoint.finish().await.unwrap();
    }

    #[tokio::test]
    async fn finish_cancels_when_host_tool_ack_arrives_before_finish_signal() {
        use tokio::io::BufReader;
        let harness = PrepareHarness::new(None).await;
        harness.bridge.admit().unwrap();

        let (peer_read, host_write) = tokio::io::duplex(64 * 1024);
        let (host_read, mut peer_write) = tokio::io::duplex(64 * 1024);
        let bridge = harness.bridge.clone();

        let peer = tokio::spawn(async move {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
            let mut reader = BufReader::new(peer_read);
            let mut line = String::new();
            let mut send = async |frame: Value| {
                peer_write
                    .write_all(format!("{frame}\n").as_bytes())
                    .await
                    .unwrap();
                peer_write.flush().await.unwrap();
            };

            line.clear();
            assert!(reader.read_line(&mut line).await.unwrap() > 0);
            let prompt: Value = serde_json::from_str(&line).unwrap();
            let prompt_id = prompt["id"].as_u64().unwrap();

            send(json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "s1",
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "sleep-remote-1",
                        "name": "mcp_maka_sleep",
                        "status": "in_progress"
                    }
                }
            }))
            .await;
            bridge.set_call_counts_for_test(0, 1);
            send(json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "s1",
                    "update": {
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": "sleep-remote-1",
                        "status": "completed"
                    }
                }
            }))
            .await;

            line.clear();
            assert!(
                tokio::time::timeout(Duration::from_millis(80), reader.read_line(&mut line))
                    .await
                    .is_err(),
                "must not cancel before bridge.finish is signalled"
            );

            bridge.finish.cancel();
            line.clear();
            let n = tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut line))
                .await
                .expect("expected immediate session/cancel once late finish signal arrives")
                .unwrap();
            assert!(n > 0);
            let cancel: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(cancel["method"], "session/cancel");
            assert_eq!(cancel["params"]["sessionId"], "s1");

            send(json!({
                "jsonrpc": "2.0",
                "id": prompt_id,
                "result": { "stopReason": "cancelled" }
            }))
            .await;
        });

        let mut io = Pipe::duplex(
            Box::new(host_write),
            BufReader::new(Box::new(host_read)),
            CancellationToken::new(),
            CancellationToken::new(),
            harness.bridge.failed.clone(),
        );
        let prompt_id = io
            .begin(
                "session/prompt",
                json!({"sessionId": "s1", "prompt": [{"type": "text", "text": "hi"}]}),
            )
            .await
            .unwrap();
        let mut turn = Turn::new("s1".into(), prompt_id, true, true, true);
        let sink = UsageSink::default();
        let outcome = turn.observe(&mut io, &sink, &harness.bridge).await.unwrap();
        assert!(matches!(outcome, Outcome::Cancelled { .. }));
        assert!(harness.bridge.finish_acked.is_cancelled());
        drop(io);
        peer.await.unwrap();
        harness.endpoint.finish().await.unwrap();
    }

    #[test]
    fn host_guidance_matches_actual_tool_exposure_contract() {
        use tools::{RecallGuidanceSurface, ToolExposure};

        // Baka session: Recall is direct, NoteRead/NoteSearch are nested in mcp_maka_exec.
        let baka_text = turn_instructions(
            None,
            history::HistoryDelivery::InlineOrResource,
            RecallGuidanceSurface {
                recall: Some(ToolExposure::Direct),
                note_read: Some(ToolExposure::Nested),
                note_search: Some(ToolExposure::Nested),
            },
        );
        assert!(
            baka_text.contains("Maka's Recall tool directly"),
            "{baka_text}"
        );
        assert!(
            !baka_text.contains("tools.Recall"),
            "Baka Recall is DirectOnly: {baka_text}"
        );
        assert!(
            baka_text.contains("tools.NoteRead/tools.NoteSearch inside mcp_maka_exec"),
            "{baka_text}"
        );
        assert!(baka_text.contains("Authoritative history"), "{baka_text}");

        // Ordinary session: both nested in mcp_maka_exec.
        let ordinary_surface = RecallGuidanceSurface {
            recall: Some(ToolExposure::Nested),
            note_read: Some(ToolExposure::Nested),
            note_search: Some(ToolExposure::Nested),
        };
        for delivery in [
            history::HistoryDelivery::InlineOrResource,
            history::HistoryDelivery::InlineOnly,
        ] {
            let text = turn_instructions(None, delivery, ordinary_surface);
            assert!(
                text.contains("tools.Recall inside mcp_maka_exec"),
                "{delivery:?}: {text}"
            );
            assert!(
                text.contains("tools.NoteRead/tools.NoteSearch inside mcp_maka_exec"),
                "{delivery:?}: {text}"
            );
            assert!(
                text.contains("Authoritative history"),
                "{delivery:?}: {text}"
            );
        }

        // Read-only external session without Recall/NoteRead gets no bogus Recall/NoteRead gate.
        let restricted = turn_instructions(
            None,
            history::HistoryDelivery::InlineOrResource,
            RecallGuidanceSurface::default(),
        );
        assert!(!restricted.contains("Recall"), "{restricted}");
        assert!(!restricted.contains("NoteRead"), "{restricted}");
        assert!(
            !restricted.contains("Authoritative history"),
            "{restricted}"
        );
    }
}
