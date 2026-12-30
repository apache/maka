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
use super::notifications::{BackgroundGuard, NotificationAdmission};
use super::*;
use maka_agent_facts::{
    durable::{ExecutionIdentity, FactId, RunId, Terminal, UnixMillis},
    message::MessageOrigin,
};
use maka_agent_state::{
    NotificationAttention, NotificationState,
    queue::{MessageResolution, Placement as QueuePlacement, QueueCommand, QueueEdit, RequestId},
};
use maka_event_log::root_store::completions::{Completion, RegisterCompletion};

#[cfg(test)]
tokio::task_local! {
    pub(super) static BEFORE_COMPLETION_ENQUEUE: Arc<settings_test_support::Script>;
}

/// The longest a delegated task waits for its caller to answer a question or approval.
const UNANSWERED_LIMIT: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct CompletionRequest {
    #[serde(default, rename = "deliverTo", skip_serializing_if = "Option::is_none")]
    deliver_to: Option<baka::delivery::DeliveryTarget>,
    source: maka_agent_facts::durable::ExecutionIdentity,
    #[serde(flatten)]
    backend: notifications::NotificationBackend,
    workspace: Workspace,
    binding: maka_sandbox::workspace::BindingStamp,
    #[serde(
        default,
        rename = "managedAtSend",
        skip_serializing_if = "std::ops::Not::not"
    )]
    managed_at_send: bool,
}
pub(super) struct ProducedArtifactSummary {
    pub name: String,
    pub mime_type: String,
    pub bytes: u64,
    pub resource_path: String,
}

const MAX_INLINE_WORKER_ARTIFACTS: usize = 20;

/// What the recipient of a finished run needs to decide its next step: the last
/// thing the worker said, artifacts produced in the run, and why it failed when it did.
#[derive(Default)]
pub(super) struct RunResult {
    pub reply: Option<String>,
    pub failure: Option<String>,
    pub artifacts: Vec<ProducedArtifactSummary>,
}

fn inline_block(tag: &str, body: Option<&str>) -> String {
    body.map(|body| format!("\n\n<{tag}>\n{body}\n</{tag}>"))
        .unwrap_or_default()
}

pub(super) fn inline_reply(reply: Option<&str>) -> String {
    inline_block("worker_result", reply)
}

impl RunResult {
    pub(super) fn inline(&self) -> String {
        let artifacts_body = if self.artifacts.is_empty() {
            None
        } else {
            let mut lines: Vec<String> = self
                .artifacts
                .iter()
                .take(MAX_INLINE_WORKER_ARTIFACTS)
                .map(|item| {
                    format!(
                        "- {} ({}, {} bytes): {}",
                        item.name, item.mime_type, item.bytes, item.resource_path
                    )
                })
                .collect();
            if self.artifacts.len() > MAX_INLINE_WORKER_ARTIFACTS {
                lines.push(format!(
                    "… (+{} more; call SessionRead to inspect all run artifacts)",
                    self.artifacts.len() - MAX_INLINE_WORKER_ARTIFACTS
                ));
            }
            Some(lines.join("\n"))
        };
        inline_reply(self.reply.as_deref())
            + inline_block("worker_artifacts", artifacts_body.as_deref()).as_str()
            + inline_block("failure_reason", self.failure.as_deref()).as_str()
    }
}
fn excerpt(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut out: String = trimmed.chars().take(1600).collect();
    if trimmed.chars().count() > 1600 {
        out.push_str("\n… [truncated]");
    }
    Some(out)
}
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum NoticeBucket {
    Unavailable,
    CancelledMessage(String),
    FinishedRun(RunId),
    AttentionRun { run: RunId, cause: AttentionCause },
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum AttentionCause {
    Interaction(String),
    Authority(String),
}

impl From<&NotificationAttention> for AttentionCause {
    fn from(reason: &NotificationAttention) -> Self {
        match reason {
            NotificationAttention::Interaction { request } => Self::Interaction(request.clone()),
            NotificationAttention::Authority { blocker } => Self::Authority(blocker.to_string()),
        }
    }
}

enum Notice {
    Finished {
        /// `Some` once the watched message ran; `None` only if cancelled before starting a Run.
        run: Option<RunId>,
        terminal: Terminal,
    },
    Unavailable,
    Attention {
        run: RunId,
        cause: AttentionCause,
    },
}

pub(super) use maka_agent_facts::message::finished_run_identity;

fn claim_retract_command_id(recipient: &str, worker_session: &str, run: RunId) -> FactId {
    let mut hash = Sha256::new();
    hash.update(b"session-read-claim");
    hash.update(recipient.as_bytes());
    hash.update([0]);
    hash.update(worker_session.as_bytes());
    hash.update([0]);
    hash.update(run.as_uuid().as_bytes());
    let bytes: [u8; 16] = hash.finalize()[..16].try_into().expect("SHA-256 prefix");
    FactId::try_from(Uuid::from_bytes(bytes)).expect("non-nil claim command id")
}

pub(super) fn interaction_attention_identity(
    session_id: &str,
    run: RunId,
    request: &str,
) -> String {
    let key = format!("session-completion/{session_id}/{run}/interaction/{request}");
    hex::encode(Sha256::digest(key.as_bytes()))[..32].to_owned()
}

fn read_session_instruction(session_id: &str) -> String {
    let local;
    let path = if session_id.starts_with("maka://root/") {
        session_id
    } else {
        local = format!("maka://session/{session_id}");
        &local
    };
    format!("Read({})", serde_json::json!({"path": path}))
}

pub(super) fn interaction_attention_message(
    language: Language,
    session_id: &str,
    request: &str,
    message_id: &str,
) -> String {
    let instruction = if session_id.starts_with("maka://root/") {
        format!("{} ({request})", read_session_instruction(session_id))
    } else {
        format!(
            "SessionRead({}) / SessionRespond({})",
            serde_json::json!({"sessionId": session_id, "view": "status_only"}),
            serde_json::json!({"sessionId": session_id, "requestId": request})
        )
    };
    maka_agent_facts::i18n::driver::delegated_task_needs_attention(
        language,
        &instruction,
        message_id,
    )
}

impl Notice {
    /// Scoped per worker Run (rather than per `SessionSend` message) once a message has
    /// landed in a Run, so steering an active worker never fans out duplicate notifications.
    fn identity(&self, session_id: &str, message_id: &str) -> String {
        let key = match self {
            Self::Finished { run: Some(run), .. } => {
                return finished_run_identity(session_id, *run);
            }
            Self::Finished { run: None, .. } => {
                format!("session-completion/{session_id}/{message_id}")
            }
            Self::Unavailable => format!("session-completion/{session_id}/unavailable"),
            Self::Attention { run, cause } => {
                let cause = match cause {
                    AttentionCause::Interaction(request) => {
                        return interaction_attention_identity(session_id, *run, request);
                    }
                    AttentionCause::Authority(blocker) => format!("authority/{blocker}"),
                };
                format!("session-completion/{session_id}/{run}/{cause}")
            }
        };
        hex::encode(Sha256::digest(key.as_bytes()))[..32].to_owned()
    }

    fn message(
        &self,
        session_id: &str,
        message_id: &str,
        result: &RunResult,
        language: Language,
    ) -> String {
        let session_read = format!(
            "SessionRead({})",
            serde_json::json!({"sessionId": session_id})
        );
        let (status, inline_result) = match self {
            Self::Finished { terminal, .. } => (
                match terminal {
                    Terminal::Completed => "completed",
                    Terminal::Failed => "failed",
                    Terminal::Cancelled => "cancelled",
                },
                result.inline(),
            ),
            Self::Unavailable => ("unavailable", String::new()),
            Self::Attention { cause, .. } => {
                let status_only = format!(
                    "SessionRead({})",
                    serde_json::json!({"sessionId": session_id, "view": "status_only"})
                );
                let instruction = match cause {
                    AttentionCause::Interaction(request) => {
                        return interaction_attention_message(
                            language, session_id, request, message_id,
                        );
                    }
                    AttentionCause::Authority(blocker) => {
                        format!("{status_only} (blocker: {blocker})")
                    }
                };
                return maka_agent_facts::i18n::driver::delegated_task_needs_attention(
                    language,
                    &instruction,
                    message_id,
                );
            }
        };
        maka_agent_facts::i18n::driver::delegated_task_ended(
            language,
            &inline_result,
            message_id,
            &read_session_instruction(session_id),
            &session_read,
            status,
        )
    }
}

struct CompletionPass<'a> {
    effort: decisions::EffortPass<'a>,
    delegated_epochs: BTreeMap<String, Option<uuid::Uuid>>,
}

#[derive(Clone)]
struct EligibleWatch {
    entry: Completion,
    request: CompletionRequest,
    resolution: MessageResolution,
    placement: QueuePlacement,
    caller_live: bool,
}

impl Owner {
    /// The result of a finished run: its last non-empty assistant message, and for
    /// a failed run the failures recorded after that message. Reads directly from
    /// the target run's canonical facts so later runs or tool bursts cannot roll it
    /// off a session-wide tail page.
    pub(super) async fn run_result(
        &self,
        session_id: &str,
        run: RunId,
        terminal: &Terminal,
    ) -> Result<RunResult, String> {
        use maka_agent_facts::{
            context::ModelPurpose,
            durable::{ExternalTaskId, Fact, StepId},
            executor::Output,
            model::{ModelPart, TextKind},
        };
        let view = self
            .session_run(session_id, run)
            .await?
            .ok_or("agent_run_unavailable")?;
        let collect_failures = *terminal == Terminal::Failed;
        let recovery_diagnostic = if collect_failures {
            view.recovery_failure_diagnostic()
        } else {
            None
        };
        let mut reply: Option<String> = None;
        let mut external_reply: Option<(ExternalTaskId, String, Vec<String>)> = None;
        let mut external_has_content = false;
        let mut failures: Vec<String> = Vec::new();
        let mut step_purposes: std::collections::HashMap<StepId, ModelPurpose> =
            std::collections::HashMap::new();

        let push_failure = |failures: &mut Vec<String>, text: String| {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return;
            }
            if failures.last().is_some_and(|prev| prev == trimmed) {
                return;
            }
            failures.push(trimmed.to_owned());
        };

        let mut end = view.revision;
        'scan: while end > 0 {
            let start = end.saturating_sub(64);
            let page = self
                .durable
                .history(run, start, (end - start) as u32)
                .await
                .map_err(|e| e.to_string())?;
            for record in page.into_iter().rev() {
                match record.fact {
                    Fact::ModelObserved {
                        attempt,
                        part:
                            ModelPart::Text {
                                text_kind: TextKind::Text,
                                text,
                                ..
                            },
                        ..
                    } => {
                        if external_reply.is_some() {
                            if external_has_content {
                                break 'scan;
                            }
                            external_reply = None;
                        }
                        if text.chunks().all(|chunk| chunk.trim().is_empty()) {
                            continue;
                        }
                        if let Some(step) = view.attempts.get(&attempt).map(|a| a.step) {
                            let purpose = match step_purposes.get(&step).copied() {
                                Some(purpose) => purpose,
                                None => {
                                    let request = self
                                        .durable
                                        .request(run, step)
                                        .await
                                        .map_err(|e| e.to_string())?;
                                    step_purposes.insert(step, request.accounting.purpose);
                                    request.accounting.purpose
                                }
                            };
                            if purpose == ModelPurpose::Summary {
                                continue;
                            }
                        }
                        reply = Some(text.to_string());
                        break 'scan;
                    }
                    Fact::ExternalTaskObserved {
                        task,
                        output: Output::OutputDelta { message_id, text },
                        ..
                    } => match &mut external_reply {
                        Some((current_task, current_id, chunks))
                            if *current_task == task && *current_id == message_id =>
                        {
                            if !text.trim().is_empty() {
                                external_has_content = true;
                            }
                            chunks.push(text);
                        }
                        Some(_) => {
                            if external_has_content {
                                break 'scan;
                            }
                            external_has_content = !text.trim().is_empty();
                            external_reply = Some((task, message_id, vec![text]));
                        }
                        None => {
                            external_has_content = !text.trim().is_empty();
                            external_reply = Some((task, message_id, vec![text]));
                        }
                    },
                    Fact::RunTerminated {
                        terminal: Terminal::Failed,
                        diagnostic,
                    } if collect_failures && !external_has_content => {
                        if let Some(diag) = recovery_diagnostic.clone().or(diagnostic) {
                            push_failure(&mut failures, diag);
                        }
                    }
                    Fact::ModelInterrupted { diagnostic, .. }
                        if collect_failures && !external_has_content =>
                    {
                        push_failure(&mut failures, diagnostic);
                    }
                    Fact::ExternalTaskClosed {
                        outcome: Terminal::Failed,
                        diagnostic: Some(diagnostic),
                        ..
                    } if collect_failures && !external_has_content => {
                        push_failure(&mut failures, diagnostic);
                    }
                    _ => {}
                }
            }
            end = start;
        }

        if reply.is_none()
            && let Some((_, _, mut chunks)) = external_reply
            && external_has_content
        {
            chunks.reverse();
            reply = Some(chunks.concat());
        }

        if collect_failures
            && failures.is_empty()
            && let Some(diag) = recovery_diagnostic
        {
            push_failure(&mut failures, diag);
        }

        failures.reverse();
        let mut deduped: Vec<String> = Vec::with_capacity(failures.len());
        for item in failures {
            if deduped.last().is_none_or(|prev| prev != &item) {
                deduped.push(item);
            }
        }

        let artifacts = self
            .durable
            .artifacts()
            .list_produced_for_run(
                maka_agent_state::artifacts::SessionScope {
                    owner: self.run_owner(),
                    session: session_id.to_owned(),
                },
                run,
            )
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter_map(|artifact| {
                let resource_path = maka_agent_facts::read::ResourceAddress::SessionAttachment {
                    session_id: session_id.to_owned(),
                    attachment_id: artifact.id,
                }
                .canonical_path()
                .ok()?;
                Some(ProducedArtifactSummary {
                    name: artifact.name,
                    mime_type: artifact
                        .mime_type
                        .unwrap_or_else(|| "application/octet-stream".into()),
                    bytes: artifact.size_bytes,
                    resource_path,
                })
            })
            .collect();

        Ok(RunResult {
            reply: reply.as_deref().and_then(excerpt),
            failure: excerpt(&deduped.join("\n")),
            artifacts,
        })
    }

    pub(super) async fn completion_request(
        &self,
        scope: &maka_capabilities::call::Scope,
        target: &str,
        option: Option<OnComplete>,
    ) -> Result<Option<CompletionRequest>, String> {
        if option.is_none() {
            return Ok(None);
        }
        let source = scope
            .identity
            .agent()
            .ok_or("agent_completion_requires_agent_caller")?;
        if source.is_automation() {
            return Err("Completion notifications require an active caller turn".into());
        }
        if source.session_id == target {
            return Err("agent_completion_requires_other_session".into());
        }
        let route = self.return_route(source).await?;
        let deliver_to = if matches!(option, Some(OnComplete::DeliverToUser)) {
            Some(self.worker_delivery_target(source, target).await?)
        } else {
            None
        };
        Ok(Some(CompletionRequest {
            deliver_to,
            managed_at_send: self.baka.is(&source.session_id)
                && self
                    .baka
                    .has_watch(target)
                    .await
                    .map_err(|e| e.to_string())?,
            source: source.clone(),
            backend: route.backend,
            workspace: route.workspace,
            binding: route.binding,
        }))
    }
    pub(super) fn completion_statement(
        &self,
        session: &str,
        message: &str,
        request: CompletionRequest,
    ) -> Result<RegisterCompletion, String> {
        Ok(RegisterCompletion {
            owner: self.prefix.clone(),
            session: session.into(),
            message: message.into(),
            recipient: request.source.session_id.clone(),
            request: serde_json::to_value(request).map_err(|e| e.to_string())?,
        })
    }
    pub(super) async fn retire_caller_completions(&self, recipient: &str) -> Result<(), String> {
        let mut after = None;
        loop {
            let page = self
                .store
                .message_completions(&self.prefix, after.as_deref())
                .await
                .map_err(|error| error.to_string())?;
            let Some(last) = page.last else {
                return Ok(());
            };
            after = Some(last);
            for entry in page.entries {
                if entry.recipient == recipient {
                    self.retire_completion(&entry).await?;
                }
            }
        }
    }
    pub(super) fn start_completion_notifications(self: &Arc<Self>) {
        let owner = self.clone();
        self.background(move |stop| async move {
            use maka_event_log::CommitTopic;

            let mut changes = owner.store.subscribe_topic(CommitTopic::MessageCompletions);
            let mut queue = owner.store.subscribe_topic(CommitTopic::Queue);
            let mut runs = owner.store.subscribe_topic(CommitTopic::RunFinished);
            let mut interactions = owner.store.subscribe_topic(CommitTopic::Interactions);
            loop {
                changes.borrow_and_update();
                queue.borrow_and_update();
                runs.borrow_and_update();
                interactions.borrow_and_update();
                if stop.is_cancelled() {
                    return;
                }
                let Some(pending) = (match owner.run_completion_delivery_pass().await {
                    Ok(pending) => pending,
                    Err(error) => {
                        tracing::warn!(%error, "Session completion notification deferred");
                        Some(true)
                    }
                }) else {
                    return;
                };
                tokio::select! {
                    () = stop.cancelled() => return,
                    () = tokio::time::sleep(Duration::from_secs(2)), if pending => {},
                    result = changes.changed() => if result.is_err() { return; },
                    result = queue.changed(), if pending => if result.is_err() { return; },
                    result = runs.changed(), if pending => if result.is_err() { return; },
                    result = interactions.changed(), if pending => if result.is_err() { return; },
                }
                tokio::select! {
                    () = stop.cancelled() => return,
                    () = tokio::time::sleep(Duration::from_millis(250)) => {},
                }
            }
        });
    }
    pub(super) async fn run_completion_delivery_pass(
        self: &Arc<Self>,
    ) -> Result<Option<bool>, String> {
        self.run_completion_delivery_pass_with_clock(now).await
    }

    pub(super) async fn run_completion_delivery_pass_with_clock(
        self: &Arc<Self>,
        clock: impl Fn() -> u64,
    ) -> Result<Option<bool>, String> {
        let mut after = None;
        loop {
            let Some(producer) = self.producer().await else {
                return Ok(None);
            };
            // Keep carry strictly inside one producer_gate acquisition; after each batch,
            // resume from the last processed key so rows retired while unlocked are never replayed.
            let mut carry: Vec<Completion> = Vec::new();
            let (batch, eof) = self.next_completion_batch(&mut after, &mut carry).await?;
            drop(carry);
            let Some(batch) = batch else {
                drop(producer);
                return Ok(Some(eof));
            };
            if !eof {
                after = batch.last().map(|entry| entry.key.clone());
            }
            let mut effort_requests = Vec::new();
            let collect_pass = match self.dynamic_effort_language().await {
                Some(language) => decisions::EffortPass::Collect {
                    language,
                    requests: &mut effort_requests,
                },
                None => decisions::EffortPass::None,
            };
            let mut pass = CompletionPass {
                effort: collect_pass,
                delegated_epochs: BTreeMap::new(),
            };
            let pass1 = self
                .deliver_completion_batch_inner(batch, clock(), &mut pass)
                .await;
            let delegated_epochs = pass.delegated_epochs;
            drop(producer);
            if !effort_requests.is_empty() {
                let deferred_pairs: BTreeSet<(String, String)> = effort_requests
                    .iter()
                    .filter_map(|req| match &req.origin {
                        MessageOrigin::SessionCompletion { session_id, .. } => {
                            Some((session_id.clone(), req.recipient.clone()))
                        }
                        _ => None,
                    })
                    .collect();
                let efforts = self.classify_notification_efforts(effort_requests).await;
                let Some(producer) = self.producer().await else {
                    return Ok(None);
                };
                let mut deferred_batch = Vec::new();
                for (worker_session, recipient) in deferred_pairs {
                    deferred_batch.extend(
                        self.live_completions_for_recipient(&worker_session, &recipient)
                            .await?,
                    );
                }
                let pass2 = if deferred_batch.is_empty() {
                    Ok(())
                } else {
                    self.deliver_completion_batch_inner(
                        deferred_batch,
                        clock(),
                        &mut CompletionPass {
                            effort: decisions::EffortPass::Apply(&efforts),
                            delegated_epochs,
                        },
                    )
                    .await
                };
                drop(producer);
                pass2?;
            }
            pass1?;
            if eof {
                return Ok(Some(true));
            }
        }
    }

    async fn live_completions_for_recipient(
        &self,
        worker_session: &str,
        recipient: &str,
    ) -> Result<Vec<Completion>, String> {
        let mut entries = Vec::new();
        let mut after = None;
        loop {
            let page = self
                .store
                .message_completions_for_recipient(
                    &self.prefix,
                    worker_session,
                    recipient,
                    after.as_deref(),
                )
                .await
                .map_err(|error| error.to_string())?;
            entries.extend(page.entries);
            let Some(last) = page.last else {
                break;
            };
            after = Some(last);
        }
        Ok(entries)
    }

    /// Settle the completion notice for `(worker_session, run)` when `recipient` has already
    /// read the finished tail via `SessionRead`. Uses the queue's sticky `RequestId` row as
    /// the sole serialization point so a concurrent background sweep with an older watch
    /// snapshot can never re-enqueue a retracted completion.
    pub(super) async fn claim_completion_on_session_read(
        self: &Arc<Self>,
        worker_session: &str,
        reader: &ExecutionIdentity,
        run: RunId,
    ) -> Result<(), String> {
        let recipient = reader.session_id.as_str();
        if worker_session == recipient {
            return Ok(());
        }
        // Check watches before queue.entry: background delivery always commits the queue row
        // before deleting the watch, so observing no watch guarantees any delivered row is
        // already visible to the subsequent queue lookup.
        if self
            .store
            .has_message_completions(&self.prefix, worker_session, recipient)
            .await
            .map_err(|error| error.to_string())?
        {
            let mut entries = Vec::new();
            let mut after = None;
            loop {
                let page = self
                    .store
                    .message_completions_for_recipient(
                        &self.prefix,
                        worker_session,
                        recipient,
                        after.as_deref(),
                    )
                    .await
                    .map_err(|error| error.to_string())?;
                let Some(last) = page.last else {
                    break;
                };
                after = Some(last);
                entries.extend(page.entries);
            }
            if !entries.is_empty() {
                self.deliver_completion_batch(entries, now()).await?;
            }
        }
        let request = RequestId(finished_run_identity(worker_session, run));
        if self
            .durable
            .queue()
            .entry(recipient.to_owned(), request.clone())
            .await
            .map_err(|error| error.to_string())?
            .is_some()
        {
            self.retract_pending_completion(reader, worker_session, run, &request)
                .await?;
        }
        Ok(())
    }
    async fn retract_pending_completion(
        &self,
        reader: &ExecutionIdentity,
        worker_session: &str,
        run: RunId,
        request: &RequestId,
    ) -> Result<(), String> {
        let recipient = reader.session_id.as_str();
        let queue = self.durable.queue();
        let command_id = claim_retract_command_id(recipient, worker_session, run);
        let _ordered = self.runs.ordered(recipient).await;
        for _ in 0..4 {
            let current = queue
                .read(recipient.to_owned())
                .await
                .map_err(|error| error.to_string())?;
            // Preserve user-Stop Held completions for the next Run; stop_queue bumps
            // queue.revision when holding, so expected_revision CAS catches concurrent Stops.
            if !current.entries.iter().any(|entry| {
                entry.request.id == *request && !matches!(entry.placement, QueuePlacement::Held)
            }) {
                return Ok(());
            }
            match queue
                .execute(
                    recipient.to_owned(),
                    QueueCommand {
                        id: command_id,
                        at: UnixMillis(now() as i64),
                        expected_revision: current.revision,
                        edit: QueueEdit::ClaimCompletion {
                            reader: reader.run_id,
                            request: request.clone(),
                        },
                    },
                    vec![],
                )
                .await
            {
                Ok(_) => return Ok(()),
                Err(error)
                    if matches!(
                        error.underlying(),
                        maka_event_log::StoreError::RevisionConflict { .. }
                    ) =>
                {
                    continue;
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        Err("agent_queue_revision_conflict".into())
    }
    /// `now` decides which unanswered requests have passed the limit.
    #[cfg(test)]
    pub(super) async fn deliver_completions_at(self: &Arc<Self>, now: u64) -> Result<bool, String> {
        let mut after = None;
        let mut carry: Vec<Completion> = Vec::new();
        loop {
            let (batch, eof) = self.next_completion_batch(&mut after, &mut carry).await?;
            let Some(batch) = batch else {
                return Ok(eof);
            };
            self.deliver_completion_batch(batch, now).await?;
            if eof {
                return Ok(true);
            }
        }
    }

    async fn next_completion_batch(
        &self,
        after: &mut Option<String>,
        carry: &mut Vec<Completion>,
    ) -> Result<(Option<Vec<Completion>>, bool), String> {
        loop {
            let page = self
                .store
                .message_completions(&self.prefix, after.as_deref())
                .await
                .map_err(|e| e.to_string())?;
            for (key, error) in &page.invalid {
                tracing::warn!(%key, %error, "Retiring an undecodable completion row");
                if let Err(error) = self
                    .store
                    .settle_message_completion(&self.prefix, key, None)
                    .await
                {
                    tracing::warn!(%key, %error, "Retiring an undecodable completion row failed");
                }
            }
            let eof = page.last.is_none();
            if let Some(last) = page.last {
                *after = Some(last);
            }
            carry.extend(page.entries);
            if carry.is_empty() {
                if eof {
                    return Ok((None, after.is_some()));
                }
                // A page of only undecodable rows is not EOF: later keys still need delivery.
                continue;
            }
            // Watches for the same (worker, recipient) are contiguous in key order; hold the
            // trailing pair until the next page confirms it is complete so pagination never
            // splits a steered Run's watches across batches.
            let split = if eof {
                carry.len()
            } else {
                let last_pair = (
                    carry.last().unwrap().session_id.as_str(),
                    carry.last().unwrap().recipient.as_str(),
                );
                carry
                    .iter()
                    .rposition(|e| (e.session_id.as_str(), e.recipient.as_str()) != last_pair)
                    .map_or(0, |idx| idx + 1)
            };
            if split == 0 {
                continue;
            }
            return Ok((Some(carry.drain(..split).collect()), eof));
        }
    }

    pub(super) async fn deliver_completion_batch(
        self: &Arc<Self>,
        entries: Vec<Completion>,
        now: u64,
    ) -> Result<(), String> {
        self.deliver_completion_batch_inner(
            entries,
            now,
            &mut CompletionPass {
                effort: decisions::EffortPass::None,
                delegated_epochs: BTreeMap::new(),
            },
        )
        .await
    }

    async fn deliver_completion_batch_inner(
        self: &Arc<Self>,
        entries: Vec<Completion>,
        now: u64,
        pass: &mut CompletionPass<'_>,
    ) -> Result<(), String> {
        type CompletionGroup = Vec<(Completion, CompletionRequest, MessageResolution)>;
        let mut groups: BTreeMap<(String, String), CompletionGroup> = BTreeMap::new();
        let mut runs = BTreeSet::new();
        for entry in entries {
            let request = match CompletionRequest::deserialize(&entry.request) {
                Ok(request) => request,
                Err(error) => {
                    tracing::warn!(key = %entry.key, %error, "Retiring an undecodable completion request");
                    if let Err(error) = self
                        .store
                        .settle_message_completion(&self.prefix, &entry.key, None)
                        .await
                    {
                        tracing::warn!(key = %entry.key, %error, "Retiring an undecodable completion request failed");
                    }
                    continue;
                }
            };
            let resolution = match self
                .durable
                .queue()
                .resolve_message(entry.session_id.clone(), entry.message_id.clone())
                .await
            {
                Ok(resolution) => resolution,
                Err(error) => {
                    tracing::warn!(%error, "Session completion delivery deferred");
                    continue;
                }
            };
            runs.insert(request.source.run_id);
            if let MessageResolution::Delivered { run, .. } = &resolution {
                runs.insert(*run);
            }
            groups
                .entry((entry.session_id.clone(), entry.recipient.clone()))
                .or_default()
                .push((entry, request, resolution));
        }
        let interaction_requests = self
            .durable
            .pending_interaction_requests(self.run_owner(), runs.clone())
            .await
            .map_err(|error| error.to_string())?;
        let states = self
            .durable
            .notification_states(self.run_owner(), runs)
            .await
            .map_err(|error| error.to_string())?;
        for ((worker_session, recipient), pair_entries) in groups {
            // One invalid route must not prevent unrelated callers from receiving results.
            if let Err(error) = self
                .deliver_pair_completions(
                    (&worker_session, &recipient),
                    pair_entries,
                    &states,
                    &interaction_requests,
                    now,
                    pass,
                )
                .await
            {
                tracing::warn!(%error, "Session completion delivery deferred");
            }
        }
        Ok(())
    }

    async fn deliver_pair_completions(
        self: &Arc<Self>,
        (worker_session, recipient): (&str, &str),
        entries: Vec<(Completion, CompletionRequest, MessageResolution)>,
        states: &BTreeMap<RunId, NotificationState>,
        interaction_requests: &BTreeMap<RunId, Vec<String>>,
        now: u64,
        pass: &mut CompletionPass<'_>,
    ) -> Result<(), String> {
        let _goal = self.goals.gate.lock().await;
        let parent = match self.session(recipient).await {
            Ok(parent) => Some(parent),
            Err(error) if error == "agent_session_unavailable" => None,
            Err(error) => return Err(error),
        };
        // When the recipient session is in a user-Stop hold, every completion must enter as a
        // Followup so the queue transitions it to Held instead of waking the session via an older
        // completed caller turn.
        let holding = self
            .durable
            .queue()
            .is_holding(recipient.to_owned())
            .await
            .map_err(|error| error.to_string())?;
        let mut eligible = Vec::with_capacity(entries.len());
        for (entry, request, resolution) in entries {
            let Some(_) = parent.as_ref().filter(|p| {
                !p.archived
                    && p.configuration.workspace == request.workspace
                    && p.configuration.binding == request.binding
            }) else {
                self.retire_completion(&entry).await?;
                continue;
            };
            let Some(source) = states
                .get(&request.source.run_id)
                .filter(|state| state.session_id == request.source.session_id)
            else {
                self.retire_completion(&entry).await?;
                continue;
            };
            let (placement, caller_live) = if source.stopped {
                if self
                    .durable
                    .queue()
                    .preserves_completions_after_stop(request.source.run_id)
                    .await
                    .map_err(|error| error.to_string())?
                {
                    (QueuePlacement::Followup, false)
                } else {
                    self.retire_completion(&entry).await?;
                    continue;
                }
            } else if holding {
                (QueuePlacement::Followup, false)
            } else {
                (
                    QueuePlacement::Completion {
                        caller: request.source.run_id,
                    },
                    source.terminal.is_none(),
                )
            };
            if let Some(frozen) = entry.notification.as_ref() {
                let notification = match serde_json::from_value::<
                    maka_agent_state::queue::PreparedRequest,
                >(frozen.clone())
                {
                    Ok(notification) => notification,
                    Err(error) => {
                        tracing::warn!(key = %entry.key, %error, "Retiring an undecodable frozen completion notification");
                        self.store
                            .settle_message_completion(&self.prefix, &entry.key, None)
                            .await
                            .map_err(|error| error.to_string())?;
                        continue;
                    }
                };
                self.settle_watch(&entry, &notification, false).await?;
                continue;
            }
            eligible.push(EligibleWatch {
                entry,
                request,
                resolution,
                placement,
                caller_live,
            });
        }
        if eligible.is_empty() {
            return Ok(());
        }
        let worker_exists = self
            .store
            .get_session::<StoredSessionConfiguration>(worker_session)
            .await
            .map_err(|e| e.to_string())?
            .is_some();
        let mut buckets: BTreeMap<NoticeBucket, (Notice, Vec<EligibleWatch>)> = BTreeMap::new();
        for watch in eligible {
            let mut classified: Vec<(NoticeBucket, Notice)> = Vec::new();
            if !worker_exists {
                classified.push((NoticeBucket::Unavailable, Notice::Unavailable));
            } else {
                match watch.resolution {
                    MessageResolution::Cancelled => classified.push((
                        NoticeBucket::CancelledMessage(watch.entry.message_id.clone()),
                        Notice::Finished {
                            run: None,
                            terminal: Terminal::Cancelled,
                        },
                    )),
                    MessageResolution::Delivered { run, .. } => {
                        let state = states
                            .get(&run)
                            .filter(|state| state.session_id == worker_session)
                            .ok_or("agent_completion_run_missing")?;
                        match &state.terminal {
                            Some(terminal) => {
                                // The worker may have handed off since the batch read its resolution.
                                let latest = self
                                    .durable
                                    .queue()
                                    .resolve_message(
                                        watch.entry.session_id.clone(),
                                        watch.entry.message_id.clone(),
                                    )
                                    .await
                                    .map_err(|error| error.to_string())?;
                                if matches!(latest, MessageResolution::Delivered { run: current, .. } if current == run)
                                {
                                    classified.push((
                                        NoticeBucket::FinishedRun(run),
                                        Notice::Finished {
                                            run: Some(run),
                                            terminal: terminal.clone(),
                                        },
                                    ));
                                }
                            }
                            None if !state.stopped => {
                                if let Some(requests) = interaction_requests
                                    .get(&run)
                                    .filter(|requests| !requests.is_empty())
                                {
                                    for request in requests {
                                        let cause = AttentionCause::Interaction(request.clone());
                                        classified.push((
                                            NoticeBucket::AttentionRun {
                                                run,
                                                cause: cause.clone(),
                                            },
                                            Notice::Attention { run, cause },
                                        ));
                                    }
                                } else if let Some(reason) = &state.attention {
                                    let cause = AttentionCause::from(reason);
                                    classified.push((
                                        NoticeBucket::AttentionRun {
                                            run,
                                            cause: cause.clone(),
                                        },
                                        Notice::Attention { run, cause },
                                    ));
                                }
                            }
                            None => {}
                        }
                    }
                    _ => {}
                }
            }
            for (bucket_key, notice) in classified {
                buckets
                    .entry(bucket_key)
                    .or_insert_with(|| (notice, Vec::new()))
                    .1
                    .push(watch.clone());
            }
        }
        for (_, (notice, watches)) in buckets {
            if let Err(error) = self
                .deliver_notice_bucket(worker_session, recipient, &notice, &watches, now, pass)
                .await
            {
                tracing::warn!(%error, "Session completion delivery deferred");
            }
        }
        Ok(())
    }

    async fn try_worker_delivery(
        &self,
        worker: &str,
        recipient: &str,
        run: RunId,
        revision: u64,
        watches: &[EligibleWatch],
    ) -> Result<bool, String> {
        let key = baka::delivery::delivery_id(worker, run);
        if self.baka.has_message(recipient, &key).await? {
            return Ok(true);
        }
        let [watch] = watches else { return Ok(false) };
        let Some(target) = &watch.request.deliver_to else {
            return Ok(false);
        };
        if !self
            .delivery_authorized(worker, &watch.request.source, target, revision)
            .await?
            || !self
                .durable
                .queue()
                .sole_delivery(recipient, watch.request.source.run_id, &target.message_id)
                .await
                .map_err(|e| e.to_string())?
        {
            return Ok(false);
        }
        if !matches!(watch.placement, QueuePlacement::Completion { .. })
            || !matches!(
                watch.resolution,
                MessageResolution::Delivered { shared: false, .. }
            )
            || self
                .durable
                .queue()
                .entry(
                    recipient.into(),
                    RequestId(finished_run_identity(worker, run)),
                )
                .await
                .map_err(|e| e.to_string())?
                .is_some()
        {
            return Ok(false);
        }
        let Some(session) = self
            .store
            .get_session::<StoredSessionConfiguration>(worker)
            .await
            .map_err(|e| e.to_string())?
            .filter(|s| !s.archived)
        else {
            return Ok(false);
        };
        let Some(answer) = self
            .final_worker_answer(worker, run, &watch.entry.message_id)
            .await?
        else {
            return Ok(false);
        };
        self.publish_worker_answer(
            &watch.request.source,
            target,
            revision,
            BakaWorkerResult {
                root_id: self.data_source.state_domain.clone(),
                session_id: worker.to_owned(),
                run_id: run,
                title: session.configuration.title,
                dispatch_id: watch.entry.message_id.clone(),
                through: answer.through,
                row: answer.row,
            },
            answer.text,
        )
        .await?;
        Ok(true)
    }

    async fn deliver_notice_bucket(
        self: &Arc<Self>,
        worker_session: &str,
        recipient: &str,
        notice: &Notice,
        watches: &[EligibleWatch],
        now: u64,
        pass: &mut CompletionPass<'_>,
    ) -> Result<(), String> {
        let display_message_id = watches
            .iter()
            .find(|w| {
                matches!(
                    w.resolution,
                    MessageResolution::Delivered { shared: false, .. }
                )
            })
            .unwrap_or(&watches[0])
            .entry
            .message_id
            .clone();
        let identity = notice.identity(worker_session, &display_message_id);
        // Classification may span several progress writes for this same worker.
        // Pin the delegation epoch, but acquire a fresh revision for the queue CAS.
        let (guard, epoch) = if self.baka.is(recipient) {
            let classified = pass.delegated_epochs.get(&identity);
            match self.baka.watch_mode(worker_session).await? {
                Some((revision, WorkMode::Delegated, epoch))
                    if classified.is_none_or(|old| *old == epoch) =>
                {
                    (
                        BackgroundGuard::Watch {
                            worker: worker_session,
                            revision,
                        },
                        epoch,
                    )
                }
                None if classified.is_none()
                    && watches.iter().any(|watch| !watch.request.managed_at_send) =>
                {
                    (BackgroundGuard::Target(None), None)
                }
                _ => {
                    for watch in watches {
                        self.retire_completion(&watch.entry).await?;
                    }
                    return Ok(());
                }
            }
        } else {
            (BackgroundGuard::Target(None), None)
        };
        if let Notice::Finished {
            run: Some(run),
            terminal: Terminal::Completed,
        } = notice
            && let BackgroundGuard::Watch { revision, .. } = guard
            && watches.iter().any(|w| w.request.deliver_to.is_some())
            && box_future(|| {
                self.try_worker_delivery(worker_session, recipient, *run, revision, watches)
            })
            .await?
        {
            for watch in watches {
                self.mark_baka_completion(worker_session, &watch.entry.message_id, recipient)
                    .await?;
                self.retire_completion(&watch.entry).await?;
            }
            return Ok(());
        }
        let request_id = maka_agent_state::queue::RequestId(identity.clone());
        let notification = if let Notice::Attention { cause, .. } = notice {
            if let Some(notified_at) = self
                .durable
                .queue()
                .entry_enqueued_at(recipient.to_owned(), request_id)
                .await
                .map_err(|error| error.to_string())?
            {
                if let AttentionCause::Interaction(id) = cause {
                    self.close_unanswered(worker_session, id, notified_at, now)
                        .await?;
                }
                return Ok(());
            }
            None
        } else {
            self.durable
                .queue()
                .entry(recipient.to_owned(), request_id)
                .await
                .map_err(|error| error.to_string())?
                .map(|existing| existing.request)
        };
        let notification = match notification {
            Some(existing) => existing,
            None => {
                let result = match notice {
                    Notice::Finished {
                        run: Some(run),
                        terminal,
                    } => self.run_result(worker_session, *run, terminal).await?,
                    _ => RunResult::default(),
                };
                let origin = MessageOrigin::SessionCompletion {
                    session_id: worker_session.to_owned(),
                    message_id: display_message_id.clone(),
                };
                if let decisions::EffortPass::Collect { language, requests } =
                    pass.effort.reborrow()
                {
                    for idx in Self::ordered_candidate_indices(watches) {
                        let candidate = &watches[idx];
                        let Ok(route) = self
                            .resolve_notification_route(
                                candidate.request.backend.clone(),
                                &candidate.request.source.session_id,
                                candidate.request.workspace.clone(),
                                candidate.request.binding,
                            )
                            .await
                        else {
                            continue;
                        };
                        if let Some(model) = route.model
                            && Self::model_supports_dynamic_effort(&model)
                        {
                            let message: MessageInput = notice
                                .message(worker_session, &display_message_id, &result, language)
                                .into();
                            if let BackgroundGuard::Watch { .. } = guard {
                                pass.delegated_epochs.insert(identity.clone(), epoch);
                            }
                            requests.push(decisions::NotificationEffortRequest {
                                recipient: recipient.to_owned(),
                                identity,
                                model,
                                origin,
                                message,
                            });
                            return Ok(());
                        }
                        break;
                    }
                }
                let effort = pass.effort.applied(recipient, &identity);
                #[cfg(test)]
                if let Ok(pause) = BEFORE_COMPLETION_ENQUEUE.try_with(Arc::clone) {
                    pause.pause().await;
                }
                let admission = self
                    .enqueue_candidates(
                        (recipient, &identity),
                        watches,
                        (origin, guard),
                        |language| {
                            notice.message(worker_session, &display_message_id, &result, language)
                        },
                        effort,
                        now,
                    )
                    .await?;
                let prepared = match admission {
                    NotificationAdmission::Queued(request) => *request,
                    NotificationAdmission::Deferred => return Ok(()),
                    NotificationAdmission::Superseded => {
                        // A progress update raced the CAS. Leave the subscription live
                        // for the next pass, unless ownership actually changed.
                        if let BackgroundGuard::Watch { .. } = guard
                            && let Some((_, WorkMode::Delegated, current)) =
                                self.baka.watch_mode(worker_session).await?
                            && current == epoch
                        {
                            return Ok(());
                        }
                        for watch in watches {
                            self.retire_completion(&watch.entry).await?;
                        }
                        return Ok(());
                    }
                };
                if matches!(notice, Notice::Attention { .. }) {
                    // Admission identity is the durable deduplication record; keep the completion watches.
                    self.admit_notification(&prepared).await?;
                    return Ok(());
                }
                prepared
            }
        };
        for watch in watches {
            self.settle_watch(&watch.entry, &notification, true).await?;
        }
        Ok(())
    }

    async fn enqueue_candidates(
        self: &Arc<Self>,
        (recipient, identity): (&str, &str),
        watches: &[EligibleWatch],
        (origin, guard): (MessageOrigin, BackgroundGuard<'_>),
        render: impl Fn(Language) -> String,
        effort: Option<&decisions::ClassifiedNotificationEffort>,
        now: u64,
    ) -> Result<NotificationAdmission, String> {
        let mut last_error: Option<String> = None;
        for idx in Self::ordered_candidate_indices(watches) {
            let candidate = &watches[idx];
            let route = match self
                .resolve_notification_route(
                    candidate.request.backend.clone(),
                    &candidate.request.source.session_id,
                    candidate.request.workspace.clone(),
                    candidate.request.binding,
                )
                .await
            {
                Ok(route) => route,
                Err(error) => {
                    last_error = Some(error);
                    continue;
                }
            };
            match self
                .prepare_notification_inner(
                    recipient,
                    Some(candidate.request.source.run_id),
                    &route,
                    identity,
                    &render,
                    origin.clone(),
                    candidate.placement.clone(),
                    guard,
                    effort,
                    UnixMillis(now as i64),
                )
                .await
                .map_err(String::from)
            {
                Ok(admission) => return Ok(admission),
                Err(error) => last_error = Some(error),
            }
        }
        match last_error {
            Some(error) => Err(error),
            None => Ok(NotificationAdmission::Deferred),
        }
    }

    /// Delivery candidate priority:
    /// 1. Currently live caller (receives notice immediately as steering rather than waiting)
    /// 2. Primary non-steered watch
    /// 3. Deterministic key order
    fn ordered_candidate_indices(watches: &[EligibleWatch]) -> Vec<usize> {
        let mut indices: Vec<usize> = (0..watches.len()).collect();
        indices.sort_by(|&a, &b| {
            let rank = |w: &EligibleWatch| {
                let shared = matches!(
                    w.resolution,
                    MessageResolution::Delivered { shared: true, .. }
                );
                (!w.caller_live, shared)
            };
            rank(&watches[a])
                .cmp(&rank(&watches[b]))
                .then_with(|| watches[a].entry.key.cmp(&watches[b].entry.key))
        });
        indices
    }

    async fn settle_watch(
        &self,
        entry: &Completion,
        notification: &maka_agent_state::queue::PreparedRequest,
        freeze_first: bool,
    ) -> Result<(), String> {
        if freeze_first {
            self.store
                .settle_message_completion(
                    &self.prefix,
                    &entry.key,
                    Some(serde_json::to_value(notification).map_err(|e| e.to_string())?),
                )
                .await
                .map_err(|e| e.to_string())?;
        }
        if self.admit_notification(notification).await? {
            self.mark_baka_completion(&entry.session_id, &entry.message_id, &entry.recipient)
                .await?;
            self.store
                .settle_message_completion(&self.prefix, &entry.key, None)
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    /// The caller was told about this question or approval. If no one answers it
    /// within the limit, the delegated task gets "no one answered" and continues.
    /// The limit counts from when the caller's attention notice was durably
    /// enqueued, so queued parallel interactions and restart delays get the full window.
    async fn close_unanswered(
        &self,
        session: &str,
        request: &str,
        notified_at: UnixMillis,
        now: u64,
    ) -> Result<(), String> {
        let notified_at = u64::try_from(notified_at.0).unwrap_or(0);
        if now.saturating_sub(notified_at) < UNANSWERED_LIMIT.as_millis() as u64 {
            return Ok(());
        }
        let interactions = self.durable.interactions();
        let Some(record) = interactions
            .read(session, request)
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(());
        };
        if record.outcome.is_some() {
            return Ok(());
        }
        interactions
            .commit_outcome(
                session,
                request,
                maka_agent_facts::interaction::InteractionOutcome::Closure {
                    reason: maka_agent_facts::interaction::ClosureReason::TimedOut,
                    committed_at: now,
                },
            )
            .await
            .map_err(|error| error.to_string())?;
        Ok(())
    }
    async fn retire_completion(&self, entry: &Completion) -> Result<(), String> {
        if self.baka.is(&entry.recipient)
            && let Some(notification) = &entry.notification
            && self
                .store
                .get_session::<StoredSessionConfiguration>(&entry.recipient)
                .await
                .map_err(|error| error.to_string())?
                .is_some()
        {
            let notification = match serde_json::from_value::<
                maka_agent_state::queue::PreparedRequest,
            >(notification.clone())
            {
                Ok(notification) => notification,
                Err(error) => {
                    tracing::warn!(key = %entry.key, %error, "Retiring an undecodable frozen completion notification");
                    return self
                        .store
                        .settle_message_completion(&self.prefix, &entry.key, None)
                        .await
                        .map_err(|error| error.to_string());
                }
            };
            if !matches!(
                self.durable
                    .queue()
                    .resolve_message(entry.recipient.clone(), notification.message_id)
                    .await
                    .map_err(|e| e.to_string())?,
                maka_agent_state::queue::MessageResolution::Missing
            ) {
                self.mark_baka_completion(&entry.session_id, &entry.message_id, &entry.recipient)
                    .await?;
            }
        }
        self.store
            .settle_message_completion(&self.prefix, &entry.key, None)
            .await
            .map_err(|error| error.to_string())
    }

    async fn mark_baka_completion(
        &self,
        worker: &str,
        message: &str,
        recipient: &str,
    ) -> Result<(), String> {
        if self.baka.is(recipient)
            && self
                .store
                .get_session::<StoredSessionConfiguration>(worker)
                .await
                .map_err(|e| e.to_string())?
                .is_some()
            && let maka_agent_state::queue::MessageResolution::Delivered { run, .. } = self
                .durable
                .queue()
                .resolve_message(worker.into(), message.into())
                .await
                .map_err(|e| e.to_string())?
        {
            let latest = self
                .durable
                .latest_run(worker.into())
                .await
                .map_err(|e| e.to_string())?
                == Some(run);
            let review = if self
                .baka
                .has_message(recipient, &super::baka::delivery::delivery_id(worker, run))
                .await?
            {
                None
            } else {
                self.durable
                    .notification_states(self.run_owner(), BTreeSet::from([run]))
                    .await
                    .map_err(|e| e.to_string())?
                    .remove(&run)
                    .and_then(|state| state.terminal)
            };
            self.baka
                .mark_completion(worker, run, latest, review)
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}
