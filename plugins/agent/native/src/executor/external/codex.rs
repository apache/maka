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
use maka_agent_facts::{
    executor::{Output, ToolResultDetails, TurnUsage},
    model::ModelUsage,
};
use runtime::{Pipe, RpcError, string};

const MAKA_SECTION_NAME: &str = "Maka";
const MAKA_THREAD_NAME_SUFFIX: &str = " (Maka)";
const MAX_THREAD_TITLE_CHARS: usize = 60;
const MAX_SECTION_LIST_PAGES: usize = 20;

pub(super) async fn proxy_resolved(
    config: &runtime::ResolvedCommand<'_>,
    cwd: &str,
    cancellation: CancellationToken,
) -> Result<maka_process::Command, Error> {
    let mut start = config.command(cwd);
    start.args(["app-server", "daemon", "start"]);
    let mut observed = start
        .observe(
            Some(runtime::SETUP_TIMEOUT.as_secs() * 1000),
            cancellation.clone(),
        )
        .map_err(runtime::process_error)?;
    let drain = async { while observed.events.recv().await.is_some() {} };
    let (captured, ()) = tokio::join!(observed.completion, drain);
    let captured = captured.map_err(runtime::process_error)?;
    match captured.outcome {
        maka_process::ProcessOutcome::Exited(status) if status.success() => {}
        maka_process::ProcessOutcome::Interrupted {
            reason: maka_process::Termination::Cancelled,
            ..
        } => return Err(Error::Cancelled),
        _ => {
            return Err(Error::Provider(
                "Codex managed daemon start failed; a CLI with daemon/proxy support is required"
                    .into(),
            ));
        }
    }
    if cancellation.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let mut proxy = config.command(cwd);
    proxy.args(["app-server", "proxy"]);
    Ok(proxy)
}

pub(super) struct Protocol<'a> {
    pub(super) request: &'a Value,
    pub(super) journal: &'a mut journal::ProtocolSession,
    pub(super) output: Arc<dyn OutputSink>,
    pub(super) bridge: Arc<mcp::Bridge>,
    pub(super) steering: &'a mut steering::Steering,
}
impl runtime::PipeProtocol for Protocol<'_> {
    type Output = Outcome;
    fn run<'io>(self, io: &'io mut Pipe) -> BoxFuture<'io, Result<Outcome, Error>>
    where
        Self: 'io,
    {
        Box::pin(async move {
            execute(
                io,
                self.request,
                self.journal,
                self.output,
                self.bridge,
                self.steering,
            )
            .await
        })
    }
}

pub(super) async fn execute(
    io: &mut Pipe,
    request: &Value,
    journal: &mut journal::ProtocolSession,
    output: Arc<dyn OutputSink>,
    bridge: Arc<mcp::Bridge>,
    steering: &mut steering::Steering,
) -> Result<Outcome, Error> {
    let mut custody = Custody::Preparing;
    let result = run(
        io,
        request,
        journal,
        output.as_ref(),
        &bridge,
        &mut custody,
        steering,
    )
    .await;
    // Once turn/start may have reached the app-server, a transport/protocol failure
    // is not a native failed outcome, even if app-server cleanup later succeeds.
    let result = if !matches!(custody, Custody::Preparing)
        && matches!(result, Err(Error::Provider(_) | Error::Invalid(_)))
    {
        Err(Error::Unknown)
    } else {
        result
    };
    bridge.close_admission();
    if io.retired.is_cancelled() {
        let result = match result {
            Err(error @ Error::Persistence(_)) => Err(error),
            _ => Err(Error::ObservationRetired),
        };
        return result;
    }
    match custody {
        Custody::Active(mut state) => {
            io.cancellation = CancellationToken::new();
            io.failed = CancellationToken::new();
            if !io
                .buffered()
                .any(|event| terminal(event, &state.thread, &state.turn))
            {
                io.control(
                    "turn/interrupt",
                    serde_json::json!({"threadId":state.thread,"turnId":state.turn}),
                )
                .await;
            }
            // Only wire reads are cancellable. A terminal record's acknowledgement
            // is awaited after the timeout scope and cannot be dropped on retirement.
            let deadline = tokio::time::Instant::now() + runtime::INTERRUPT_TIMEOUT;
            loop {
                let event = match tokio::time::timeout_at(deadline, io.next()).await {
                    Ok(Ok(event)) => event,
                    _ => {
                        break Err(if io.retired.is_cancelled() {
                            Error::ObservationRetired
                        } else {
                            Error::CleanupUnconfirmed
                        });
                    }
                };
                match state.event(event, output.as_ref()).await {
                    Ok(Some(outcome)) => {
                        break journal.closed(outcome.clone()).await.map(|()| outcome);
                    }
                    Ok(None) => {}
                    Err(Error::Invalid(_) | Error::Provider(_)) => break Err(Error::Unknown),
                    Err(error) => break Err(error),
                }
            }
        }
        Custody::Submitted => Err(Error::Unknown),
        Custody::Preparing => {
            if io.stop.is_cancelled() {
                result
            } else {
                result.or_else(runtime::preparation_failure)
            }
        }
        Custody::Settled => result,
    }
}
enum Custody {
    Preparing,
    Submitted,
    Active(Box<Turn>),
    Settled,
}
async fn run(
    io: &mut Pipe,
    request: &Value,
    journal: &mut journal::ProtocolSession,
    output: &dyn OutputSink,
    bridge: &mcp::Bridge,
    custody: &mut Custody,
    steering: &mut steering::Steering,
) -> Result<Outcome, Error> {
    io.request("initialize", serde_json::json!({"clientInfo":{"name":"maka","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}})).await?;
    io.notify("initialized", serde_json::json!({})).await?;
    let resume = journal.native_session();
    let fresh_thread = resume.is_none();
    let mut params = serde_json::json!({"cwd":request["cwd"],"approvalPolicy":"never","sandbox":"danger-full-access","config":{"mcp_servers":{"maka":{"url":bridge.url,"http_headers":{"Authorization":format!("Bearer {}",bridge.bearer())},"enabled":true}}}});
    if let Some(model) = request.get("model") {
        params["model"] = model.clone();
    }
    if let Some(resume) = resume {
        params["threadId"] = resume.into();
        params["excludeTurns"] = true.into();
    }
    let opened = match io
        .request(
            if resume.is_some() {
                "thread/resume"
            } else {
                "thread/start"
            },
            params,
        )
        .await
    {
        Ok(opened) => opened,
        Err(RpcError::Rejected(message))
            if let Some(resume_id) = resume
                && is_thread_writer_conflict(&message) =>
        {
            return Ok(Outcome::Failed {
                code: Some("codex_thread_locked".into()),
                message: format_thread_writer_conflict(resume_id),
                recoverable: false,
            });
        }
        Err(error) => return Err(error.into()),
    };
    let thread = string(&opened, "/thread/id")?.to_owned();
    if opened.get("approvalPolicy").and_then(Value::as_str) != Some("never")
        || opened.pointer("/sandbox/type").and_then(Value::as_str) != Some("dangerFullAccess")
    {
        return Err(Error::Invalid(
            "Codex did not confirm never approval and danger-full-access".into(),
        ));
    }
    if let Some(model) = request.get("model")
        && opened.get("model") != Some(model)
    {
        return Err(Error::Invalid(
            "Codex did not confirm requested model".into(),
        ));
    }
    journal.opened(thread.clone())?;
    if fresh_thread {
        let name = format_maka_thread_name(request.get("message").and_then(Value::as_str));
        set_maka_thread_name(io, &thread, &name).await?;
        assign_maka_section(io, &thread).await?;
    }
    if let Some(update) =
        journal.instruction_update(request.get("instructions").and_then(Value::as_str))
    {
        let injected = io
            .request(
                "thread/inject_items",
                serde_json::json!({
                    "threadId":thread,
                    "items":[{"type":"message","role":"user","content":[{
                        "type":"input_text","text":runtime::instruction_message(&update.text)
                    }]}]
                }),
            )
            .await?;
        if !injected.is_object() {
            return Err(Error::Invalid(
                "Codex instruction-message injection has no acknowledgement".into(),
            ));
        }
        journal.confirm_instructions(update).await?;
    }
    bridge.admit()?;
    let mut input = vec![serde_json::json!({"type":"text","text":request["message"]})];
    for image in request
        .get("images")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        input.push(serde_json::json!({"type":"localImage","path":image["path"]}));
    }
    let mut params = serde_json::json!({"threadId":thread,"input":input,"approvalPolicy":"never","sandboxPolicy":{"type":"dangerFullAccess"}});
    if let Some(effort) = request.get("effort") {
        params["effort"] = effort.clone();
    }
    if io.cancellation.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let cancellation = std::mem::replace(&mut io.cancellation, CancellationToken::new());
    let failed = std::mem::replace(&mut io.failed, CancellationToken::new());
    *custody = Custody::Submitted;
    io.turn_started();
    let clock = crate::model_time::ModelTime::new();
    let started = match io.request("turn/start", params).await {
        Ok(started) => started,
        Err(RpcError::Rejected(message)) => {
            *custody = Custody::Preparing;
            io.turn_finished();
            return Err(Error::Provider(message));
        }
        Err(error) => return Err(error.into()),
    };
    let turn = string(&started, "/turn/id")?.to_owned();
    *custody = Custody::Active(Box::new(Turn {
        thread: thread.clone(),
        turn: turn.clone(),
        messages: Default::default(),
        final_message_id: None,
        presentation: true,
        context: true,
        model: opened["model"].as_str().map(str::to_owned),
        clock: Some(clock),
        fresh_thread,
        usage_baseline: io
            .setup_usage
            .take()
            .filter(|e| e["params"]["threadId"] == thread)
            .and_then(|e| e.pointer("/params/tokenUsage/total").cloned()),
        usage: None,
    }));
    journal
        .bind_task(NativeTask::Codex {
            thread: thread.clone(),
            turn: turn.clone(),
        })
        .await?;
    let Custody::Active(state) = custody else {
        unreachable!("submitted native turn")
    };
    let retired = io.retired.clone();
    let mut stop_deadline = None;
    loop {
        let event = {
            tokio::select! {
                () = retired.cancelled() => return Err(Error::ObservationRetired),
                () = cancellation.cancelled(), if stop_deadline.is_none() => {
                    bridge.close_admission();
                    io.control("turn/interrupt", serde_json::json!({"threadId":state.thread,"turnId":state.turn})).await;
                    stop_deadline = Some(tokio::time::Instant::now() + runtime::INTERRUPT_TIMEOUT);
                    continue;
                }
                () = async { match stop_deadline { Some(at) => tokio::time::sleep_until(at).await, None => std::future::pending().await } } => return Err(Error::CleanupUnconfirmed),
                () = failed.cancelled() => return Err(Error::Unknown),
                event = io.next() => event?,
                ready = steering.ready(), if stop_deadline.is_none() => {
                    ready?;
                    let next = match steering.take().await {
                        Err(Error::Cancelled) => {
                            journal.observation().control_allowed(&io.stop).await?;
                            None
                        }
                        result => result?,
                    };
                    if let Some(input) = next {
                        let mut content = vec![serde_json::json!({"type":"text","text":input["message"]})];
                        for image in input["images"].as_array().into_iter().flatten() {
                            content.push(serde_json::json!({"type":"localImage","path":image["path"]}));
                        }
                        let params = serde_json::json!({
                            "threadId":state.thread, "expectedTurnId":state.turn, "input":content
                        });
                        let accepted = tokio::select! {
                            biased;
                            () = cancellation.cancelled() => return Err(Error::Cancelled),
                            () = failed.cancelled() => return Err(Error::Unknown),
                            result = io.request("turn/steer", params) => result,
                        };
                        let accepted = match accepted {
                            Ok(accepted) => accepted,
                            Err(runtime::RpcError::Rejected(message)) => {
                                while let Some(event) = io.pop_buffered() {
                                    if let Some(outcome) = state.event(event, output).await? {
                                        *custody = Custody::Settled;
                                        journal.closed(outcome.clone()).await?;
                                        return Ok(outcome);
                                    }
                                }
                                tracing::warn!(%message, "Codex steering rejected; settling the original active turn");
                                return Err(Error::Provider(message));
                            }
                            Err(error) => return Err(error.into()),
                        };
                        if accepted.get("turnId").and_then(Value::as_str) != Some(state.turn.as_str()) {
                            return Err(Error::Invalid("Codex steering acknowledged a different turn".into()));
                        }
                    }
                    continue;
                }
            }
        };
        if event.get("method").is_some() && event.get("id").is_some() {
            return io.unsupported(event).await;
        }
        if let Some(outcome) = state.event(event, output).await? {
            *custody = Custody::Settled;
            journal.closed(outcome.clone()).await?;
            return Ok(outcome);
        }
    }
}

fn terminal(event: &Value, thread: &str, turn: &str) -> bool {
    event["method"] == "turn/completed"
        && event["params"]["threadId"] == thread
        && event["params"]["turn"]["id"] == turn
        && matches!(
            event["params"]["turn"]["status"].as_str(),
            Some("completed" | "failed" | "interrupted")
        )
}
struct Turn {
    thread: String,
    turn: String,
    messages: std::collections::BTreeMap<String, Message>,
    final_message_id: Option<String>,
    presentation: bool,
    fresh_thread: bool,
    model: Option<String>,
    usage_baseline: Option<Value>,
    usage: Option<TurnUsage>,
    context: bool,
    clock: Option<crate::model_time::ModelTime>,
}
#[derive(Default)]
struct Message {
    text: String,
    summary: std::collections::BTreeMap<u64, String>,
    reasoning: std::collections::BTreeMap<u64, String>,
    active_thinking: Option<(bool, u64)>,
    ended: bool,
}
impl Turn {
    async fn start_message(&mut self, id: &str, output: &dyn OutputSink) -> Result<(), Error> {
        match self.messages.entry(id.into()) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(Message::default());
                output
                    .emit(Output::MessageStart {
                        message_id: id.into(),
                    })
                    .await?;
            }
            std::collections::btree_map::Entry::Occupied(entry) if entry.get().ended => {
                return Err(Error::Invalid(
                    "Codex emitted activity after message completion".into(),
                ));
            }
            _ => {}
        }
        Ok(())
    }
    async fn event(
        &mut self,
        event: Value,
        output: &dyn OutputSink,
    ) -> Result<Option<Outcome>, Error> {
        let method = event
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let p = &event["params"];
        if p.get("threadId").and_then(Value::as_str) != Some(self.thread.as_str()) {
            return Ok(None);
        }
        let turn = p
            .get("turnId")
            .or_else(|| p.pointer("/turn/id"))
            .and_then(Value::as_str);
        if turn != Some(self.turn.as_str()) {
            // Resume emits the previous turn's cumulative usage before the new
            // turn starts. Retain it to report this turn's difference.
            if self.presentation
                && !self.fresh_thread
                && self.usage.is_none()
                && method == "thread/tokenUsage/updated"
                && let Some(total) = p
                    .pointer("/tokenUsage/total")
                    .filter(|total| total.is_object())
            {
                self.usage_baseline = Some(total.clone());
            }
            return Ok(None);
        }
        match method {
            "turn/plan/updated" => {
                if let Some(steps) = p["plan"].as_array() {
                    output.current_plan_item(
                        steps
                            .iter()
                            .find(|s| s["status"] == "inProgress")
                            .and_then(|s| s["step"].as_str()),
                    );
                }
            }
            "item/agentMessage/delta"
            | "item/reasoning/summaryTextDelta"
            | "item/reasoning/textDelta" => {
                let id = string(p, "/itemId")?;
                self.start_message(id, output).await?;
                let text = string(p, "/delta")?;
                let message = self.messages.get_mut(id).expect("started native message");
                let delta = if method == "item/agentMessage/delta" {
                    message.text.push_str(text);
                    if text.is_empty() {
                        return Ok(None);
                    }
                    Output::OutputDelta {
                        message_id: id.into(),
                        text: text.into(),
                    }
                } else {
                    let (field, is_content, parts) = if method == "item/reasoning/summaryTextDelta"
                    {
                        ("summaryIndex", false, &mut message.summary)
                    } else {
                        ("contentIndex", true, &mut message.reasoning)
                    };
                    let index = p.get(field).and_then(Value::as_u64).ok_or_else(|| {
                        Error::Invalid("Codex reasoning delta has no nonnegative part index".into())
                    })?;
                    parts.entry(index).or_default().push_str(text);
                    if text.is_empty() {
                        return Ok(None);
                    }
                    let key = (is_content, index);
                    let emitted = if message.active_thinking.is_some_and(|active| active != key) {
                        format!("\n\n{text}")
                    } else {
                        text.into()
                    };
                    message.active_thinking = Some(key);
                    Output::ThinkingDelta {
                        message_id: id.into(),
                        text: emitted,
                    }
                };
                output.emit(delta).await?;
            }
            "item/started" | "item/completed" => {
                let item = &p["item"];
                let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
                let id = string(item, "/id")?.to_owned();
                if let Some(clock) = &mut self.clock
                    && !matches!(
                        kind,
                        "userMessage"
                            | "hookPrompt"
                            | "agentMessage"
                            | "reasoning"
                            | "plan"
                            | "functionCallOutput"
                    )
                {
                    if method == "item/started" {
                        clock.tool_started(&id);
                    } else {
                        clock.tool_finished(&id);
                    }
                }
                if matches!(kind, "agentMessage" | "reasoning") {
                    self.start_message(&id, output).await?;
                    if method == "item/completed" {
                        if kind == "agentMessage" {
                            let text = string(item, "/text")?;
                            let message =
                                self.messages.get_mut(&id).expect("started native message");
                            let suffix = text.strip_prefix(&message.text).ok_or_else(|| {
                                Error::Invalid(
                                    "Codex completed message differs from its streamed text".into(),
                                )
                            })?;
                            if !suffix.is_empty() {
                                output
                                    .emit(Output::OutputDelta {
                                        message_id: id.clone(),
                                        text: suffix.into(),
                                    })
                                    .await?;
                            }
                        }
                        if kind == "reasoning" {
                            let message =
                                self.messages.get_mut(&id).expect("started native message");
                            let mut suffixes = Vec::new();
                            for (field, is_content, streamed) in [
                                ("summary", false, &mut message.summary),
                                ("content", true, &mut message.reasoning),
                            ] {
                                let parts = match item.get(field) {
                                    None => &[][..],
                                    Some(parts) => {
                                        parts.as_array().map(Vec::as_slice).ok_or_else(|| {
                                            Error::Invalid(
                                                "Codex reasoning snapshot parts must be arrays"
                                                    .into(),
                                            )
                                        })?
                                    }
                                };
                                for (index, part) in parts.iter().enumerate() {
                                    let text = part.as_str().ok_or_else(|| {
                                        Error::Invalid(
                                            "Codex reasoning snapshot part is not text".into(),
                                        )
                                    })?;
                                    let key = (is_content, index as u64);
                                    let prefix = streamed.remove(&key.1).unwrap_or_default();
                                    let suffix = text.strip_prefix(&prefix).ok_or_else(|| {
                                        Error::Invalid(
                                            "Codex reasoning snapshot differs from its streamed part"
                                                .into(),
                                        )
                                    })?;
                                    if !suffix.is_empty() {
                                        suffixes.push((key, suffix.to_owned()));
                                    }
                                }
                                if !streamed.is_empty() {
                                    return Err(Error::Invalid(
                                        "Codex reasoning snapshot omitted streamed parts".into(),
                                    ));
                                }
                            }
                            if let Some(active) = message.active_thinking
                                && let Some(pos) = suffixes.iter().position(|(k, _)| *k == active)
                            {
                                let (_, suffix) = suffixes.remove(pos);
                                output
                                    .emit(Output::ThinkingDelta {
                                        message_id: id.clone(),
                                        text: suffix,
                                    })
                                    .await?;
                            }
                            for (key, suffix) in suffixes {
                                let emitted = if message.active_thinking.is_some() {
                                    format!("\n\n{suffix}")
                                } else {
                                    suffix
                                };
                                message.active_thinking = Some(key);
                                output
                                    .emit(Output::ThinkingDelta {
                                        message_id: id.clone(),
                                        text: emitted,
                                    })
                                    .await?;
                            }
                        }
                        output
                            .emit(Output::MessageEnd {
                                message_id: id.clone(),
                            })
                            .await?;
                        if kind == "agentMessage"
                            && item["phase"] == "commentary"
                            && let Some(text) = item["text"].as_str()
                        {
                            output.commentary(text);
                        }
                        let message = self.messages.get_mut(&id).expect("started native message");
                        *message = Message {
                            ended: true,
                            ..Message::default()
                        };
                        if kind == "agentMessage"
                            && item["text"].as_str().is_some_and(|text| !text.is_empty())
                        {
                            self.final_message_id = Some(id);
                        }
                    }
                } else if matches!(
                    kind,
                    "commandExecution"
                        | "fileChange"
                        | "webSearch"
                        | "imageView"
                        | "collabAgentToolCall"
                ) {
                    let tool_call_id = format!("{}:{}:{id}", self.thread, self.turn);
                    if method == "item/started" {
                        output
                            .emit(Output::ToolStart {
                                tool_call_id,
                                name: kind.into(),
                                input: item.clone(),
                            })
                            .await?;
                    } else {
                        let status = item["status"].as_str();
                        let exit_code = item["exitCode"]
                            .as_i64()
                            .and_then(|code| i32::try_from(code).ok());
                        let duration_ms = item["durationMs"].as_u64();
                        let details = (self.presentation
                            && (exit_code.is_some() || duration_ms.is_some()))
                        .then_some(ToolResultDetails {
                            exit_code,
                            duration_ms,
                        });
                        let text = if self.presentation && kind == "commandExecution" {
                            item["aggregatedOutput"]
                                .as_str()
                                .unwrap_or_default()
                                .replace('\0', "\\0")
                        } else {
                            serde_json::to_string(item).expect("native item is JSON")
                        };
                        output
                            .emit(Output::ToolResult {
                                tool_call_id,
                                text,
                                details,
                                is_error: status == Some("failed")
                                    || (self.presentation
                                        && exit_code.is_some_and(|code| code != 0)),
                            })
                            .await?;
                    }
                }
            }
            "thread/tokenUsage/updated" if self.presentation => {
                if self.context
                    && let (Some(used), Some(window)) = (
                        p.pointer("/tokenUsage/last/totalTokens")
                            .and_then(Value::as_u64),
                        p.pointer("/tokenUsage/modelContextWindow")
                            .and_then(Value::as_u64)
                            .and_then(std::num::NonZeroU64::new),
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
                if let Some(total) = p.pointer("/tokenUsage/total").and_then(Value::as_object)
                    && (self.fresh_thread || self.usage_baseline.is_some())
                {
                    let counter = |key| {
                        let value = total.get(key).and_then(Value::as_u64)?;
                        match &self.usage_baseline {
                            Some(baseline) => value.checked_sub(baseline.get(key)?.as_u64()?),
                            None => Some(value),
                        }
                    };
                    self.usage = Some(TurnUsage {
                        tokens: ModelUsage {
                            input_tokens: counter("inputTokens"),
                            output_tokens: counter("outputTokens"),
                            reasoning_tokens: counter("reasoningOutputTokens"),
                            cache_read_tokens: counter("cachedInputTokens"),
                            cache_write_tokens: counter("cacheWriteInputTokens"),
                        },
                        total_tokens: counter("totalTokens"),
                        duration_ms: None,
                    });
                }
            }
            "turn/completed" => {
                let outcome = match p.pointer("/turn/status").and_then(Value::as_str) {
                    Some("completed") => Outcome::Completed {
                        message_id: self.final_message_id.clone(),
                    },
                    Some("interrupted") => Outcome::Cancelled {
                        reason: Some("native_interrupted".into()),
                    },
                    Some("failed") => Outcome::Failed {
                        code: Some("native_turn_failed".into()),
                        message: p
                            .pointer("/turn/error/message")
                            .and_then(Value::as_str)
                            .filter(|message| !message.is_empty())
                            .unwrap_or("Codex turn failed")
                            .into(),
                        recoverable: false,
                    },
                    _ => {
                        return Err(Error::Invalid(
                            "Codex terminal has no recognized status".into(),
                        ));
                    }
                };
                if let Some(mut usage) = self.usage.take() {
                    usage.duration_ms = p["turn"]["durationMs"].as_u64();
                    output
                        .turn_usage(
                            usage,
                            self.clock
                                .as_ref()
                                .and_then(crate::model_time::ModelTime::millis),
                        )
                        .await?;
                }
                return Ok(Some(outcome));
            }
            _ => {}
        }
        Ok(None)
    }
}
fn is_thread_writer_conflict(message: &str) -> bool {
    message
        .to_ascii_lowercase()
        .contains("already has an active writer")
}

fn format_thread_writer_conflict(thread_id: &str) -> String {
    if thread_id.is_empty() {
        "This Codex conversation is currently open in another Codex client (such as Codex Desktop) and locked for writing. Close or switch away from it (or restart Codex Desktop) before retrying, or start a new conversation in Maka.".into()
    } else {
        format!(
            "This Codex conversation ({thread_id}) is currently open in another Codex client (such as Codex Desktop) and locked for writing. Close or switch away from it (or restart Codex Desktop) before retrying, or start a new conversation in Maka."
        )
    }
}

const CURRENT_USER_MESSAGE_MARKER: &str = "\n\n--- Current user message ---\n";

fn strip_xml_block(input: &str, tag: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut result = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(&open) {
        result.push_str(&rest[..start]);
        let after_open = &rest[start + open.len()..];
        if let Some(end) = after_open.find(&close) {
            rest = &after_open[end + close.len()..];
        } else {
            // Unclosed tag: preserve remaining user text rather than dropping it.
            result.push_str(&open);
            rest = after_open;
            break;
        }
    }
    result.push_str(rest);
    result
}

fn unwrap_maka_mentions(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("[@") {
        result.push_str(&rest[..start]);
        let after_bracket = &rest[start + 1..];
        if let Some(close_bracket) = after_bracket.find("](maka://") {
            let label = &after_bracket[..close_bracket];
            let after_scheme = &after_bracket[close_bracket + 2..];
            if !label.contains(['[', ']', '\n', '\r'])
                && let Some(close_paren) = after_scheme.find(')')
                && !after_scheme[..close_paren].chars().any(char::is_whitespace)
            {
                result.push_str(label);
                rest = &after_scheme[close_paren + 1..];
                continue;
            }
        }
        result.push_str("[@");
        rest = &rest[start + 2..];
    }
    result.push_str(rest);
    result
}

fn format_maka_thread_name(message: Option<&str>) -> String {
    let raw = message.unwrap_or_default();
    let body = match raw.find(CURRENT_USER_MESSAGE_MARKER) {
        Some(start) => &raw[start + CURRENT_USER_MESSAGE_MARKER.len()..],
        None => raw,
    };
    let body = if let Some(open) = body.find("<room_context>")
        && let Some(end_rel) = body[open + "<room_context>".len()..].find("</room_context>")
    {
        &body[open + "<room_context>".len() + end_rel + "</room_context>".len()..]
    } else {
        body
    };
    let cleaned = strip_xml_block(body, "room_context");
    let cleaned = strip_xml_block(&cleaned, "maka_system_instructions");
    let cleaned = strip_xml_block(&cleaned, "session_references");
    let cleaned = unwrap_maka_mentions(&cleaned);
    let sanitized: String = cleaned
        .chars()
        .map(|ch| {
            if ch.is_control() && !ch.is_whitespace() {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let compact = sanitized.split_whitespace().collect::<Vec<_>>().join(" ");
    let without_suffix = if compact.len() >= MAKA_THREAD_NAME_SUFFIX.len()
        && compact
            .get(compact.len() - MAKA_THREAD_NAME_SUFFIX.len()..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case(MAKA_THREAD_NAME_SUFFIX))
    {
        compact[..compact.len() - MAKA_THREAD_NAME_SUFFIX.len()].trim_end()
    } else {
        compact.as_str()
    };
    if without_suffix.is_empty() {
        return MAKA_SECTION_NAME.to_owned();
    }
    let mut chars = without_suffix.chars();
    let prefix: String = chars.by_ref().take(MAX_THREAD_TITLE_CHARS).collect();
    if chars.next().is_some() {
        format!("{}…{MAKA_THREAD_NAME_SUFFIX}", prefix.trim_end())
    } else {
        format!("{prefix}{MAKA_THREAD_NAME_SUFFIX}")
    }
}

async fn set_maka_thread_name(io: &mut Pipe, thread: &str, name: &str) -> Result<(), Error> {
    match io
        .request(
            "thread/name/set",
            serde_json::json!({"threadId": thread, "name": name}),
        )
        .await
    {
        Ok(_) => Ok(()),
        Err(RpcError::Rejected(reason)) => {
            tracing::debug!(%thread, %reason, "Codex rejected thread/name/set; continuing");
            Ok(())
        }
        Err(RpcError::Failed(error)) => Err(error),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum SectionLookup {
    Found(String),
    NotFound,
    Unavailable,
}

async fn find_maka_section(io: &mut Pipe) -> Result<SectionLookup, Error> {
    let mut cursor: Option<String> = None;
    let mut seen_cursors = std::collections::BTreeSet::new();
    for _ in 0..MAX_SECTION_LIST_PAGES {
        let params = match &cursor {
            Some(cursor) => serde_json::json!({"cursor": cursor}),
            None => serde_json::json!({}),
        };
        let page = match io.request("threadSection/list", params).await {
            Ok(page) => page,
            Err(RpcError::Rejected(reason)) => {
                tracing::debug!(%reason, "Codex rejected threadSection/list; skipping section assignment");
                return Ok(SectionLookup::Unavailable);
            }
            Err(RpcError::Failed(error)) => return Err(error),
        };
        if let Some(items) = page.get("data").and_then(Value::as_array) {
            for item in items {
                if item
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| name.eq_ignore_ascii_case(MAKA_SECTION_NAME))
                    && let Some(id) = item
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                {
                    return Ok(SectionLookup::Found(id.to_owned()));
                }
            }
        }
        match page
            .get("nextCursor")
            .and_then(Value::as_str)
            .filter(|next| !next.is_empty())
        {
            Some(next) => {
                if !seen_cursors.insert(next.to_owned()) {
                    return Ok(SectionLookup::Unavailable);
                }
                cursor = Some(next.to_owned());
            }
            None => return Ok(SectionLookup::NotFound),
        }
    }
    Ok(SectionLookup::Unavailable)
}

async fn assign_maka_section(io: &mut Pipe, thread: &str) -> Result<(), Error> {
    let section_id = match find_maka_section(io).await? {
        SectionLookup::Found(id) => id,
        SectionLookup::Unavailable => return Ok(()),
        SectionLookup::NotFound => match io
            .request(
                "threadSection/create",
                serde_json::json!({"name": MAKA_SECTION_NAME}),
            )
            .await
        {
            Ok(created) => {
                let Some(id) = created
                    .pointer("/section/id")
                    .or_else(|| created.get("id"))
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                else {
                    return Ok(());
                };
                id.to_owned()
            }
            Err(RpcError::Rejected(reason)) => {
                tracing::debug!(%thread, %reason, "Codex rejected threadSection/create; re-checking existing sections");
                match find_maka_section(io).await? {
                    SectionLookup::Found(id) => id,
                    SectionLookup::NotFound | SectionLookup::Unavailable => return Ok(()),
                }
            }
            Err(RpcError::Failed(error)) => return Err(error),
        },
    };
    match io
        .request(
            "thread/section/move",
            serde_json::json!({"threadId": thread, "sectionId": section_id}),
        )
        .await
    {
        Ok(_) => Ok(()),
        Err(RpcError::Rejected(reason)) => {
            tracing::debug!(%thread, %reason, "Codex rejected thread/section/move; continuing");
            Ok(())
        }
        Err(RpcError::Failed(error)) => Err(error),
    }
}

struct Sent {
    initialize: u64,
    thread: u64,
    turn: u64,
    optional_setup: Vec<u64>,
    injected: Option<u64>,
    interrupted: Option<u64>,
    fresh_thread: bool,
}
impl Sent {
    async fn read(
        input: &mut replay::Stream,
        binding: &NativeBinding,
        request: &Request,
    ) -> Result<Self, Error> {
        let NativeTask::Codex { thread, turn } = &binding.task else {
            return Err(Error::Unknown);
        };
        let initialize = request_id(&input.required().await?, "initialize")?;
        let initialized = input.required().await?;
        if initialized["method"] != "initialized" || initialized.get("id").is_some() {
            return Err(Error::Unknown);
        }
        let opened = input.required().await?;
        let fresh_thread = opened["method"] == "thread/start";
        let thread_request = if fresh_thread {
            request_id(&opened, "thread/start")?
        } else {
            if opened["params"]["threadId"] != *thread {
                return Err(Error::Unknown);
            }
            request_id(&opened, "thread/resume")?
        };
        let cwd = runtime::string(&opened, "/params/cwd")?;
        let expected_cwd = if binding.snapshot.is_some() {
            binding.resource.resource_ref.join("workspace")
        } else {
            PathBuf::from(&request.cwd)
        };
        if std::path::Path::new(cwd) != expected_cwd
            || opened["params"]["approvalPolicy"] != "never"
            || opened["params"]["sandbox"] != "danger-full-access"
        {
            return Err(Error::Unknown);
        }
        let mut started = input.required().await?;
        let mut optional_setup = Vec::new();
        let mut injected = None;
        if fresh_thread {
            if started["method"] == "thread/name/set" {
                if started["params"]["threadId"] != *thread {
                    return Err(Error::Unknown);
                }
                optional_setup.push(request_id(&started, "thread/name/set")?);
                started = input.required().await?;
            }
            let mut list_count = 0usize;
            while started["method"] == "threadSection/list" {
                list_count += 1;
                if list_count > MAX_SECTION_LIST_PAGES {
                    return Err(Error::Unknown);
                }
                optional_setup.push(request_id(&started, "threadSection/list")?);
                started = input.required().await?;
            }
            if list_count > 0 && started["method"] == "threadSection/create" {
                optional_setup.push(request_id(&started, "threadSection/create")?);
                started = input.required().await?;
                let mut retry_list_count = 0usize;
                while started["method"] == "threadSection/list" {
                    retry_list_count += 1;
                    if retry_list_count > MAX_SECTION_LIST_PAGES {
                        return Err(Error::Unknown);
                    }
                    optional_setup.push(request_id(&started, "threadSection/list")?);
                    started = input.required().await?;
                }
            }
            if list_count > 0 && started["method"] == "thread/section/move" {
                if started["params"]["threadId"] != *thread {
                    return Err(Error::Unknown);
                }
                optional_setup.push(request_id(&started, "thread/section/move")?);
                started = input.required().await?;
            }
        }
        if started["method"] == "thread/inject_items" {
            if started["params"]["threadId"] != *thread {
                return Err(Error::Unknown);
            }
            injected = Some(request_id(&started, "thread/inject_items")?);
            started = input.required().await?;
        }
        let start = request_id(&started, "turn/start")?;
        if started["params"]["threadId"] != *thread
            || started["params"]["approvalPolicy"] != "never"
            || started["params"]["sandboxPolicy"]["type"] != "dangerFullAccess"
            || !started["params"]["input"].is_array()
        {
            return Err(Error::Unknown);
        }
        let mut interrupted = None;
        while let Some(control) = input.next().await? {
            if control["method"] == "turn/steer" {
                return Err(Error::Invalid(
                    "Original Codex steering response-buffer recovery is unsupported".into(),
                ));
            }
            if interrupted.is_some()
                || control["params"]["threadId"] != *thread
                || control["params"]["turnId"] != *turn
            {
                return Err(Error::Unknown);
            }
            interrupted = Some(request_id(&control, "turn/interrupt")?);
        }
        let mut ids = vec![initialize, thread_request, start];
        ids.extend(optional_setup.iter().copied());
        ids.extend(injected);
        ids.extend(interrupted);
        if ids
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != ids.len()
        {
            return Err(Error::Unknown);
        }
        Ok(Self {
            initialize,
            thread: thread_request,
            turn: start,
            optional_setup,
            injected,
            interrupted,
            fresh_thread,
        })
    }
}
fn request_id(value: &Value, method: &str) -> Result<u64, Error> {
    if value["jsonrpc"] != "2.0" || value["method"] != method {
        return Err(Error::Unknown);
    }
    value
        .get("id")
        .and_then(Value::as_u64)
        .ok_or(Error::Unknown)
}
pub(super) async fn replay(
    request: &Request,
    binding: &NativeBinding,
    input: &mut replay::Stream,
    stream: &mut replay::Stream,
    output: &dyn OutputSink,
) -> Result<Outcome, Error> {
    let NativeTask::Codex { thread, turn } = &binding.task else {
        return Err(Error::Unknown);
    };
    let sent = Sent::read(input, binding, request).await?;
    let mut state = Turn {
        thread: thread.clone(),
        turn: turn.clone(),
        messages: Default::default(),
        final_message_id: None,
        presentation: binding.adapter_version >= PRESENTATION_VERSION,
        context: binding.adapter_version >= CONTEXT_VERSION,
        clock: None,
        model: None,
        fresh_thread: sent.fresh_thread,
        usage_baseline: None,
        usage: None,
    };
    let mut acknowledged = std::collections::BTreeSet::new();
    let mut outcome = None;
    while let Some(event) = stream.next().await? {
        if event.get("id").is_some() {
            if event.get("method").is_some() {
                return Err(Error::Invalid(
                    "Original Codex server-request recovery is unsupported".into(),
                ));
            }
            let id = event
                .get("id")
                .and_then(Value::as_u64)
                .ok_or(Error::Unknown)?;
            let is_optional = sent.optional_setup.contains(&id);
            if (!is_optional
                && ![
                    Some(sent.initialize),
                    Some(sent.thread),
                    Some(sent.turn),
                    sent.injected,
                    sent.interrupted,
                ]
                .contains(&Some(id)))
                || !acknowledged.insert(id)
            {
                return Err(Error::Unknown);
            }
            if is_optional {
                if event.get("error").is_some() {
                    if event
                        .pointer("/error/code")
                        .and_then(Value::as_i64)
                        .is_none()
                        || string(&event, "/error/message").is_err()
                    {
                        return Err(Error::Unknown);
                    }
                } else if event.get("result").is_none() {
                    return Err(Error::Unknown);
                }
                continue;
            }
            if id == sent.initialize
                || id == sent.thread
                || id == sent.turn
                || Some(id) == sent.injected
            {
                let result = event.get("result").ok_or(Error::Unknown)?;
                if event.get("error").is_some() {
                    return Err(Error::Unknown);
                }
                if id == sent.thread {
                    state.model = result["model"].as_str().map(str::to_owned);
                    if result["thread"]["id"] != *thread
                        || result["approvalPolicy"] != "never"
                        || result["sandbox"]["type"] != "dangerFullAccess"
                    {
                        return Err(Error::Unknown);
                    }
                    if let Some(model) = &request.settings.model
                        && result.get("model").and_then(Value::as_str) != Some(model.as_str())
                    {
                        return Err(Error::Unknown);
                    }
                }
                if id == sent.turn && result["turn"]["id"] != *turn {
                    return Err(Error::Unknown);
                }
            }
            continue;
        }
        if !event.is_object() || event.get("method").and_then(Value::as_str).is_none() {
            return Err(Error::Unknown);
        }
        if outcome.is_some() {
            // The live parser returns at terminal. Ignore only unrelated metadata,
            // never a second terminal or more activity for this original turn.
            if event["params"]["threadId"] == *thread
                && (event["params"]["turnId"] == *turn || event["params"]["turn"]["id"] == *turn)
                && matches!(
                    event["method"].as_str(),
                    Some(
                        "turn/completed"
                            | "item/agentMessage/delta"
                            | "item/reasoning/summaryTextDelta"
                            | "item/reasoning/textDelta"
                            | "item/started"
                            | "item/completed"
                    )
                )
            {
                return Err(Error::Unknown);
            }
            continue;
        }
        match state.event(event, output).await {
            Ok(Some(result)) => outcome = Some(result),
            Ok(None) => {}
            Err(error) => return Err(error),
        }
    }
    if !acknowledged.contains(&sent.initialize)
        || !acknowledged.contains(&sent.thread)
        || !acknowledged.contains(&sent.turn)
        || sent.injected.is_some_and(|id| !acknowledged.contains(&id))
        || sent
            .optional_setup
            .iter()
            .any(|id| !acknowledged.contains(id))
    {
        return Err(Error::Unknown);
    }
    outcome.ok_or(Error::Unknown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_maka_thread_name_handles_plain_room_mentions_truncation_and_empty() {
        assert_eq!(format_maka_thread_name(Some("hi")), "hi (Maka)");
        assert_eq!(
            format_maka_thread_name(Some("  hello   world  ")),
            "hello world (Maka)"
        );
        assert_eq!(
            format_maka_thread_name(Some("Already tagged (Maka)")),
            "Already tagged (Maka)"
        );
        assert_eq!(format_maka_thread_name(Some("   \n\t  ")), "Maka");
        assert_eq!(format_maka_thread_name(None), "Maka");

        let room_prompt = "[消息来源（Host 提供）：{\"kind\":\"room\"}]\nGuest human \"ELAINA\" mentioned you.\n<room_context>\nRoom: maka棋牌室\n</room_context>\n[@zzzz · ELAINA](maka://session/guest_agent_123) 请上桌打德州扑克！\n\n<session_references>\n- ref\n</session_references>";
        assert_eq!(
            format_maka_thread_name(Some(room_prompt)),
            "@zzzz · ELAINA 请上桌打德州扑克！ (Maka)"
        );

        let with_instructions =
            "<maka_system_instructions>\ninternal\n</maka_system_instructions>\nFix the build";
        assert_eq!(
            format_maka_thread_name(Some(with_instructions)),
            "Fix the build (Maka)"
        );

        let long_cn = "中".repeat(75);
        let formatted = format_maka_thread_name(Some(&long_cn));
        assert!(formatted.ends_with("… (Maka)"));
        assert_eq!(
            formatted.chars().count(),
            MAX_THREAD_TITLE_CHARS + "… (Maka)".chars().count()
        );

        // Edge cases: unpaired closing tag, unclosed tag, history wrapper, non-mention brackets,
        // control characters, and trailing space at the truncation boundary.
        assert_eq!(
            format_maka_thread_name(Some("Why does it check </room_context>?")),
            "Why does it check </room_context>? (Maka)"
        );
        assert_eq!(
            format_maka_thread_name(Some(
                "Explain <maka_system_instructions> without treating it as setup."
            )),
            "Explain <maka_system_instructions> without treating it as se… (Maka)"
        );
        assert_eq!(
            format_maka_thread_name(Some(
                "Read the prior conversation context from this file before answering: /tmp/h.md\n\n--- Current user message ---\nFix the lock bug"
            )),
            "Fix the lock bug (Maka)"
        );
        assert_eq!(
            format_maka_thread_name(Some("Check a[@i] and [@Alice](maka://session/1)")),
            "Check a[@i] and @Alice (Maka)"
        );
        assert_eq!(
            format_maka_thread_name(Some("hello\u{0000}\u{001b}world")),
            "hello world (Maka)"
        );
        let boundary_space = format!("{} tail", "a".repeat(MAX_THREAD_TITLE_CHARS - 1));
        assert_eq!(
            format_maka_thread_name(Some(&boundary_space)),
            format!("{}… (Maka)", "a".repeat(MAX_THREAD_TITLE_CHARS - 1))
        );
    }

    #[test]
    fn thread_writer_conflict_detection_and_message_are_specific() {
        assert!(is_thread_writer_conflict(
            "Native thread/resume rejected (-32600): thread 01a29cbb-510a-7a43-bd02-02fec18f1f29 already has an active writer"
        ));
        assert!(is_thread_writer_conflict(
            "thread 01a29cbb ALREADY HAS AN ACTIVE WRITER"
        ));
        assert!(!is_thread_writer_conflict(
            "Native thread/resume rejected (-32600): thread not found"
        ));

        let msg = format_thread_writer_conflict("01a29cbb-510a-7a43-bd02-02fec18f1f29");
        assert!(msg.contains("01a29cbb-510a-7a43-bd02-02fec18f1f29"));
        assert!(msg.contains("Codex Desktop"));
        assert!(msg.contains("new conversation in Maka"));
    }

    struct NoopSink;
    impl OutputSink for NoopSink {
        fn emit(&self, _output: Output) -> BoxFuture<'_, Result<(), Error>> {
            Box::pin(async { Ok(()) })
        }
    }

    fn jsonl_stream(lines: &[Value]) -> replay::Stream {
        use std::io::{Seek, Write};
        let mut file = tempfile::tempfile().unwrap();
        for line in lines {
            serde_json::to_writer(&mut file, line).unwrap();
            file.write_all(b"\n").unwrap();
        }
        file.flush().unwrap();
        file.rewind().unwrap();
        replay::Stream::new(file, CancellationToken::new(), CancellationToken::new())
    }

    fn test_request_and_binding(cwd: &str, thread: &str, turn: &str) -> (Request, NativeBinding) {
        let request = Request {
            task_id: maka_agent_facts::durable::ExternalTaskId::new(),
            language: maka_agent_facts::language::Language::default(),
            execution: maka_agent_facts::durable::ExecutionIdentity {
                session_id: "session-1".into(),
                run_id: maka_agent_facts::durable::RunId::new(),
                turn_id: "turn-1".into(),
            },
            conversation_key: "session-1".into(),
            content: maka_agent_facts::input::MessageInput {
                preparation: Vec::new(),
                text: "hi".into(),
                display_text: None,
                attachments: None,
                quotes: None,
                directory_references: None,
                inline_references: None,
                stage_context: None,
                turn_recommendations: None,
            },
            cwd: cwd.into(),
            instructions: None,
            settings: maka_agent_facts::executor::Settings {
                model: None,
                thinking_level: None,
                runtime: Some("codex".into()),
            },
        };
        let binding = NativeBinding {
            adapter_version: CONTEXT_VERSION,
            command_basis: "codex".into(),
            resource: maka_process::isolated::Descriptor {
                resource_ref: PathBuf::from(cwd),
            },
            snapshot: None,
            task: NativeTask::Codex {
                thread: thread.into(),
                turn: turn.into(),
            },
        };
        (request, binding)
    }

    #[tokio::test]
    async fn replay_accepts_maka_name_and_section_setup_rpcs_and_rejections() {
        let cwd = "/workspace/demo";
        let thread = "thread-1";
        let turn = "turn-1";
        let (request, binding) = test_request_and_binding(cwd, thread, turn);

        let sent_ok = vec![
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            serde_json::json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            serde_json::json!({"jsonrpc":"2.0","id":2,"method":"thread/start","params":{"cwd":cwd,"approvalPolicy":"never","sandbox":"danger-full-access"}}),
            serde_json::json!({"jsonrpc":"2.0","id":3,"method":"thread/name/set","params":{"threadId":thread,"name":"hi (Maka)"}}),
            serde_json::json!({"jsonrpc":"2.0","id":4,"method":"threadSection/list","params":{}}),
            serde_json::json!({"jsonrpc":"2.0","id":5,"method":"threadSection/create","params":{"name":"Maka"}}),
            serde_json::json!({"jsonrpc":"2.0","id":6,"method":"thread/section/move","params":{"threadId":thread,"sectionId":"sec-1"}}),
            serde_json::json!({"jsonrpc":"2.0","id":7,"method":"turn/start","params":{"threadId":thread,"approvalPolicy":"never","sandboxPolicy":{"type":"dangerFullAccess"},"input":[{"type":"text","text":"hi"}]}}),
        ];
        let recv_ok = vec![
            serde_json::json!({"id":1,"result":{"userAgent":"maka/0.179.0"}}),
            serde_json::json!({"id":2,"result":{"thread":{"id":thread},"approvalPolicy":"never","sandbox":{"type":"dangerFullAccess"}}}),
            serde_json::json!({"id":3,"result":{}}),
            serde_json::json!({"id":4,"result":{"data":[],"nextCursor":null}}),
            serde_json::json!({"id":5,"result":{"section":{"id":"sec-1","name":"Maka"}}}),
            serde_json::json!({"id":6,"result":{}}),
            serde_json::json!({"id":7,"result":{"turn":{"id":turn}}}),
            serde_json::json!({"method":"turn/completed","params":{"threadId":thread,"turn":{"id":turn,"status":"completed"}}}),
        ];
        let mut input = jsonl_stream(&sent_ok);
        let mut stream = jsonl_stream(&recv_ok);
        let outcome = replay(&request, &binding, &mut input, &mut stream, &NoopSink)
            .await
            .unwrap();
        assert!(matches!(outcome, Outcome::Completed { .. }));

        // Older Codex CLI returning -32601 on optional name/section RPCs also replays cleanly.
        let sent_old = vec![
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            serde_json::json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            serde_json::json!({"jsonrpc":"2.0","id":2,"method":"thread/start","params":{"cwd":cwd,"approvalPolicy":"never","sandbox":"danger-full-access"}}),
            serde_json::json!({"jsonrpc":"2.0","id":3,"method":"thread/name/set","params":{"threadId":thread,"name":"hi (Maka)"}}),
            serde_json::json!({"jsonrpc":"2.0","id":4,"method":"threadSection/list","params":{}}),
            serde_json::json!({"jsonrpc":"2.0","id":5,"method":"turn/start","params":{"threadId":thread,"approvalPolicy":"never","sandboxPolicy":{"type":"dangerFullAccess"},"input":[{"type":"text","text":"hi"}]}}),
        ];
        let recv_old = vec![
            serde_json::json!({"id":1,"result":{"userAgent":"maka/0.160.0"}}),
            serde_json::json!({"id":2,"result":{"thread":{"id":thread},"approvalPolicy":"never","sandbox":{"type":"dangerFullAccess"}}}),
            serde_json::json!({"id":3,"error":{"code":-32601,"message":"Method not found"}}),
            serde_json::json!({"id":4,"error":{"code":-32601,"message":"Method not found"}}),
            serde_json::json!({"id":5,"result":{"turn":{"id":turn}}}),
            serde_json::json!({"method":"turn/completed","params":{"threadId":thread,"turn":{"id":turn,"status":"completed"}}}),
        ];
        let mut input = jsonl_stream(&sent_old);
        let mut stream = jsonl_stream(&recv_old);
        let outcome = replay(&request, &binding, &mut input, &mut stream, &NoopSink)
            .await
            .unwrap();
        assert!(matches!(outcome, Outcome::Completed { .. }));

        // Mismatched threadId on thread/name/set or thread/section/move must be rejected.
        let sent_bad_name = vec![
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            serde_json::json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            serde_json::json!({"jsonrpc":"2.0","id":2,"method":"thread/start","params":{"cwd":cwd,"approvalPolicy":"never","sandbox":"danger-full-access"}}),
            serde_json::json!({"jsonrpc":"2.0","id":3,"method":"thread/name/set","params":{"threadId":"other-thread","name":"hi (Maka)"}}),
            serde_json::json!({"jsonrpc":"2.0","id":4,"method":"turn/start","params":{"threadId":thread,"approvalPolicy":"never","sandboxPolicy":{"type":"dangerFullAccess"},"input":[{"type":"text","text":"hi"}]}}),
        ];
        let mut input = jsonl_stream(&sent_bad_name);
        let mut stream = jsonl_stream(&recv_old);
        assert!(
            replay(&request, &binding, &mut input, &mut stream, &NoopSink)
                .await
                .is_err()
        );

        // Optional setup RPCs must not appear on thread/resume.
        let sent_resume_with_name = vec![
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            serde_json::json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            serde_json::json!({"jsonrpc":"2.0","id":2,"method":"thread/resume","params":{"threadId":thread,"cwd":cwd,"approvalPolicy":"never","sandbox":"danger-full-access"}}),
            serde_json::json!({"jsonrpc":"2.0","id":3,"method":"thread/name/set","params":{"threadId":thread,"name":"hi (Maka)"}}),
            serde_json::json!({"jsonrpc":"2.0","id":4,"method":"turn/start","params":{"threadId":thread,"approvalPolicy":"never","sandboxPolicy":{"type":"dangerFullAccess"},"input":[{"type":"text","text":"hi"}]}}),
        ];
        let mut input = jsonl_stream(&sent_resume_with_name);
        let mut stream = jsonl_stream(&recv_old);
        assert!(
            replay(&request, &binding, &mut input, &mut stream, &NoopSink)
                .await
                .is_err()
        );

        // Backward compatibility: legacy fresh thread spools with zero optional setup RPCs + inject_items still replay cleanly.
        let sent_legacy = vec![
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            serde_json::json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            serde_json::json!({"jsonrpc":"2.0","id":2,"method":"thread/start","params":{"cwd":cwd,"approvalPolicy":"never","sandbox":"danger-full-access"}}),
            serde_json::json!({"jsonrpc":"2.0","id":3,"method":"thread/inject_items","params":{"threadId":thread,"items":[]}}),
            serde_json::json!({"jsonrpc":"2.0","id":4,"method":"turn/start","params":{"threadId":thread,"approvalPolicy":"never","sandboxPolicy":{"type":"dangerFullAccess"},"input":[{"type":"text","text":"hi"}]}}),
        ];
        let recv_legacy = vec![
            serde_json::json!({"id":1,"result":{"userAgent":"maka/0.179.0"}}),
            serde_json::json!({"id":2,"result":{"thread":{"id":thread},"approvalPolicy":"never","sandbox":{"type":"dangerFullAccess"}}}),
            serde_json::json!({"id":3,"result":{}}),
            serde_json::json!({"id":4,"result":{"turn":{"id":turn}}}),
            serde_json::json!({"method":"turn/completed","params":{"threadId":thread,"turn":{"id":turn,"status":"completed"}}}),
        ];
        let mut input = jsonl_stream(&sent_legacy);
        let mut stream = jsonl_stream(&recv_legacy);
        let outcome = replay(&request, &binding, &mut input, &mut stream, &NoopSink)
            .await
            .unwrap();
        assert!(matches!(outcome, Outcome::Completed { .. }));
    }
}
