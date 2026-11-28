/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements. See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership. The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License. You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied. See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use super::*;
use maka_agent_state::discovery::{
    DiscoveryCommit, DiscoveryStore, DossierUpsert, DossierUpsertOutcome,
};
use maka_event_log::{
    StoreError,
    root_store::DataWriter,
    writeback::{Prepared, Statement},
};
use schemars::JsonSchema;

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum NotifyIntent {
    Quiet,
    Interrupt { reason: String },
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Upsert {
    #[serde(flatten)]
    dossier: DossierUpsert,
    notify_intent: NotifyIntent,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Finish {
    note: String,
    #[serde(default)]
    checked_topic_ids: Vec<TopicId>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReadTopic {
    topic_id: TopicId,
}

enum Call {
    Upsert { input: Upsert, fingerprint: String },
    Finish(Finish),
    List,
    Read(ReadTopic),
}

#[derive(Serialize, Deserialize)]
struct DossierOrigin {
    workspace: Workspace,
    binding: maka_sandbox::workspace::BindingStamp,
}

pub(super) fn origin(target: &ScheduledTarget) -> Result<Value, String> {
    serde_json::to_value(DossierOrigin {
        workspace: target.workspace.clone(),
        binding: target.binding,
    })
    .map_err(reason)
}
impl scheduler::Scheduler {
    pub(in crate::owner) fn dossier_tools(self: &Arc<Self>) -> Vec<ToolRegistration> {
        [
            (UPSERT,
             "Save one topic with expected_revision (zero for creation). Use a stable subject title. Linked task IDs are references for display. Use interrupt when the user needs to act now.",
             schemars::schema_for!(Upsert), ToolSemantics::ExclusiveStep),
            (FINISH,
             "End the investigation turn cleanly after saving all UpsertDossier updates (or when nothing material changed). Pass checked_topic_ids for topics reviewed without further material changes.",
             schemars::schema_for!(Finish), ToolSemantics::FinishTurn),
            (LIST, "List compact discovery topics and user leads in urgency order.",
             schemars::schema_for!(DossiersRead), ToolSemantics::Parallel),
            (READ, "Read one topic with its evidence, revision history, choices and related task IDs.",
             schemars::schema_for!(ReadTopic), ToolSemantics::Parallel),
        ].into_iter().map(|(name, description, schema, semantics)| ToolRegistration {
            definition: ToolDefinition {
                provider: None,
                name: name.into(),
                description: description.into(),
                input_schema: schema.into(),
                output_schema: None,
                freeform: None,
            },
            nesting: ToolNesting::DirectOnly,
            semantics,
            handler: ToolHandler::Prepared(self.clone()),
        }).collect()
    }
    pub(in crate::owner) fn prepare_dossier_tool(
        &self,
        name: String,
        input: Value,
        context: ToolCallContext,
        cancellation: CancellationToken,
    ) -> PreparationFuture {
        let owner = self.link.get().and_then(Weak::upgrade);
        Box::pin(async move {
            let owner = owner.ok_or(ToolRejection::Unavailable)?;
            if cancellation.is_cancelled() {
                return Err(ToolRejection::Cancelled);
            }
            let call = match name.as_str() {
                UPSERT => {
                    let fingerprint = hex::encode(Sha256::digest(
                        serde_json::to_vec(&input).expect("JSON tool input"),
                    ));
                    serde_json::from_value(input).map(|input| Call::Upsert { input, fingerprint })
                }
                FINISH => serde_json::from_value(input).map(Call::Finish),
                LIST => serde_json::from_value::<DossiersRead>(input).map(|_| Call::List),
                READ => serde_json::from_value(input).map(Call::Read),
                _ => return Err(ToolRejection::Unavailable),
            }
            .map_err(|e| ToolRejection::InvalidInput {
                message: e.to_string(),
            })?;
            Ok(PreparedEffect::new(move |cancel| {
                Box::pin(async move {
                    if cancel.is_cancelled() {
                        return Err(ToolError::Failed("discovery_cancelled".into()));
                    }
                    let captured = owner.clone();
                    let value = owner
                        .workers
                        .spawn(async move { captured.dossier_call(call, context, cancel).await })
                        .await
                        .map_err(|e| ToolError::OutcomeUnknown(e.to_string()))??;
                    Ok(value.into())
                })
            }))
        })
    }
}

pub(super) fn write_error(e: StoreError) -> ToolError {
    let mut cause = &e;
    while let StoreError::Shared(inner) = cause {
        cause = inner;
    }
    match cause {
        StoreError::CommitUnknown(_)
        | StoreError::OperationUnknown
        | StoreError::RollbackFailed { .. } => ToolError::OutcomeUnknown(e.to_string()),
        _ => ToolError::Failed(e.to_string()),
    }
}

impl Owner {
    async fn dossier_call(
        &self,
        call: Call,
        context: ToolCallContext,
        cancel: CancellationToken,
    ) -> Result<Value, ToolError> {
        match call {
            Call::Finish(input) => {
                if input.note.trim().is_empty() || input.note.len() > records::MAX_TEXT_BYTES {
                    return Err(ToolError::Failed(
                        "provide a concise investigation note".into(),
                    ));
                }
                if cancel.is_cancelled() {
                    return Err(ToolError::Failed("discovery_cancelled".into()));
                }
                self.complete_discovery(
                    context,
                    Report::NoReport {
                        note: input.note,
                        notes: vec![],
                    },
                    input.checked_topic_ids,
                )
                .await?;
                Ok(serde_json::json!({"recorded":true}))
            }
            Call::Upsert { input, fingerprint } => {
                let _gate = self.scheduler.gate.lock().await;
                if cancel.is_cancelled() {
                    return Err(ToolError::Failed("discovery_cancelled".into()));
                }
                let (_, job) = self
                    .scheduler
                    .investigation()
                    .await
                    .map_err(ToolError::Failed)?;
                let job = job.ok_or_else(|| ToolError::Failed("discovery_not_active".into()))?;
                let source_revision = self
                    .check_discovery_invocation(&context, &job)
                    .await
                    .map_err(ToolError::Failed)?;
                if !matches!(job.phase, Phase::Investigating { result: None }) {
                    return Err(ToolError::Failed("discovery_already_finished".into()));
                }
                if input.dossier.expected_revision.is_none() {
                    return Err(ToolError::Failed("expected_revision is required".into()));
                }
                let custody = context
                    .custody
                    .as_deref()
                    .ok_or_else(|| ToolError::Failed("agent_work_custody_unavailable".into()))?;
                let writer = self
                    .store
                    .data_writer_for_work(custody, &job.worker)
                    .map_err(write_error)?;
                let guard = self
                    .store
                    .session(&job.bot)
                    .await
                    .map_err(write_error)?
                    .revision_guard(&writer, source_revision)
                    .map_err(write_error)?;
                let op = DossierMutation {
                    call_id: context.tool_use_id(),
                    caller: maka_agent_state::CallerFence {
                        execution: context.execution,
                        expected_basis: None,
                    },
                    fingerprint,
                    source: guard,
                    target: job.approval.target,
                    scheduler: self.scheduler.clone(),
                    discovery: self.discovery.clone(),
                    writer: writer.clone(),
                    input,
                    at: UnixMillis(now() as i64),
                };
                let result = writer.write(op).await.map_err(write_error)?;
                self.scheduler.wake.notify_one();
                Ok(result)
            }
            Call::List | Call::Read(_) => {
                if let Call::Read(input) = &call
                    && self
                        .session(&context.execution.session_id)
                        .await
                        .map_err(ToolError::Failed)?
                        .configuration
                        .dossier_topic
                        .is_some()
                {
                    let detail = self
                        .discovery
                        .read_thread_dossier(
                            input.topic_id.clone(),
                            maka_agent_state::CallerFence {
                                execution: context.execution,
                                expected_basis: None,
                            },
                        )
                        .await
                        .map_err(write_error)?;
                    return Ok(model_detail(detail));
                }
                if self.bot.is(&context.execution.session_id) {
                    self.check_bot_invocation(&context)
                        .await
                        .map_err(ToolError::Failed)?;
                } else {
                    let (_, job) = self
                        .scheduler
                        .investigation()
                        .await
                        .map_err(ToolError::Failed)?;
                    if let Some(job) = job.filter(|j| j.worker == context.execution.session_id) {
                        self.check_discovery_invocation(&context, &job)
                            .await
                            .map_err(ToolError::Failed)?;
                    } else {
                        return Err(ToolError::Failed("discovery_not_active".into()));
                    }
                }
                Ok(match call {
                    Call::List => Value::Array(
                        self.discovery
                            .list_dossiers()
                            .await
                            .map_err(write_error)?
                            .into_iter()
                            .map(model_summary)
                            .collect(),
                    ),
                    Call::Read(input) => self
                        .discovery
                        .detail(input.topic_id)
                        .await
                        .map_err(write_error)?
                        .map_or(Value::Null, model_detail),
                    _ => unreachable!(),
                })
            }
        }
    }

    pub(super) async fn commit_discovery_writes<S: Statement>(
        &self,
        dossier: S,
        writes: Vec<Mutation>,
    ) -> Result<S::Output, StoreError> {
        let writer = self.store.data_writer()?;
        let storage = self.scheduler.storage.prepare_statement(writes, &writer)?;
        writer.write(WithStorage(dossier, storage)).await
    }
}
fn model_summary(row: maka_agent_facts::discovery::DossierSummary) -> Value {
    serde_json::json!({
        "topic_id": row.topic_id, "title": row.title, "signal": row.signal, "window_at": row.window_at,
        "revision": row.revision, "last_material_change_at": row.last_material_change_at,
        "muted": row.muted, "artifact_count": row.artifact_count,
    })
}

fn model_detail(detail: DossierDetail) -> Value {
    let dossier = detail.dossier;
    serde_json::json!({
        "topic_id": dossier.topic_id, "title": dossier.title, "signal": dossier.signal,
        "revision": dossier.revision, "priority_weight": dossier.priority_weight, "window_at": dossier.window_at,
        "summary_md": dossier.summary_md, "linked_task_ids": dossier.linked_task_ids,
        "thread_session_id": dossier.thread_session_id, "muted": dossier.muted,
        "last_checked_at": dossier.last_checked_at, "last_material_change_at": dossier.last_material_change_at,
        "last_notified_revision": dossier.last_notified_revision, "last_interrupt_reason": dossier.last_interrupt_reason,
        "last_interrupt_at": dossier.last_interrupt_at, "created_at": dossier.created_at, "updated_at": dossier.updated_at,
        "artifacts": dossier.artifacts.into_iter().map(|artifact| serde_json::json!({
            "path": artifact.path, "purpose": artifact.purpose, "sha256": artifact.sha256,
        })).collect::<Vec<_>>(),
        "revisions": detail.revisions,
    })
}

struct WithStorage<A, B>(A, B);
impl<A: Statement, B: Statement> Statement for WithStorage<A, B> {
    type Value = (A::Value, B::Value);
    type Output = A::Output;
    const PREPARE_OFF_THREAD: bool = A::PREPARE_OFF_THREAD || B::PREPARE_OFF_THREAD;
    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        let mut held = self.0.retain();
        held.extend(self.1.retain());
        held
    }
    fn prepare(self) -> Result<Self, StoreError> {
        Ok(Self(self.0.prepare()?, self.1.prepare()?))
    }
    fn execute(&self, c: &rusqlite::Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let a = self.0.execute(c)?;
        let b = self.1.execute(c)?;
        Ok(Prepared {
            value: (a.value, b.value),
            changed: a.changed || b.changed,
            notification: a.notification.combine(b.notification),
        })
    }
    fn committed((a, b): Self::Value) -> Self::Output {
        B::committed(b);
        A::committed(a)
    }
    fn isolated_rejection(e: &StoreError) -> bool {
        A::isolated_rejection(e) || B::isolated_rejection(e)
    }
}

struct DossierMutation {
    caller: maka_agent_state::CallerFence,
    source: maka_event_log::root_store::SessionRevisionGuard,
    call_id: String,
    fingerprint: String,
    target: ScheduledTarget,
    scheduler: Arc<scheduler::Scheduler>,
    discovery: DiscoveryStore,
    writer: DataWriter,
    input: Upsert,
    at: UnixMillis,
}
const LAST_UPSERT: &str = "discovery/last-upsert";
#[derive(Serialize, Deserialize)]
struct UpsertReceipt {
    call_id: String,
    fingerprint: String,
    result: Value,
}
impl Statement for DossierMutation {
    type Value = (Value, Option<DiscoveryCommit<DossierUpsertOutcome>>);
    type Output = Value;
    fn execute(&self, c: &rusqlite::Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let invalid = |s: &str| StoreError::InvalidTransition(s.into());
        if self.caller.status(c)? != maka_agent_state::CallerStatus::Current {
            return Err(invalid("discovery_execution_closed"));
        }
        self.source.validate(c)?;
        let storage = &self.scheduler.storage;
        let last = storage.read_in_transaction(c, LAST_UPSERT, &self.writer)?;
        if let Some(receipt) = last.as_ref().and_then(|r| r.data.value()) {
            let receipt: UpsertReceipt = serde_json::from_value(receipt.clone())?;
            if receipt.call_id == self.call_id {
                if receipt.fingerprint != self.fingerprint {
                    return Err(invalid("discovery_dossier_call_conflict"));
                }
                return Ok(Prepared {
                    value: (receipt.result, None),
                    changed: false,
                    notification: maka_event_log::writeback::Notification::NONE,
                });
            }
        }
        let active = storage
            .read_in_transaction(c, ACTIVE, &self.writer)?
            .ok_or_else(|| invalid("discovery_not_active"))?;
        let mut job: Job = serde_json::from_value(
            active
                .data
                .value()
                .ok_or_else(|| invalid("discovery_not_active"))?
                .clone(),
        )?;
        if job.worker != self.caller.execution.session_id
            || job.approval.target != self.target
            || !matches!(job.phase, Phase::Investigating { result: None })
        {
            return Err(invalid("discovery_not_active"));
        }
        let Upsert {
            dossier,
            notify_intent,
        } = &self.input;
        let reason = match notify_intent {
            NotifyIntent::Quiet => None,
            NotifyIntent::Interrupt { reason } => Some(reason.clone()),
        };
        let mut writes = Vec::new();
        let source = serde_json::to_value(DossierOrigin {
            workspace: self.target.workspace.clone(),
            binding: self.target.binding,
        })?;
        let dossier = self
            .discovery
            .upsert_statement(dossier.clone(), reason.clone(), Some(source), self.at)
            .execute(c)?;
        let result = serde_json::to_value(&dossier.value.result)?;
        let receipt = UpsertReceipt {
            call_id: self.call_id.clone(),
            fingerprint: self.fingerprint.clone(),
            result: result.clone(),
        };
        writes.push(Mutation {
            key: LAST_UPSERT.into(),
            expected_revision: last.map(|r| r.revision),
            data: Data::Present(serde_json::to_value(receipt)?),
        });
        if dossier.value.result.notified {
            let NotifyIntent::Interrupt { reason } = notify_intent else {
                return Err(invalid("missing discovery notification reason"));
            };
            job.interrupts.push(DossierNotice {
                topic: dossier.value.result.topic_id.clone(),
                revision: dossier.value.result.revision,
                summary: self.input.dossier.summary_md.chars().take(1024).collect(),
                reason: reason.chars().take(256).collect(),
            });
        }
        if !job.upserted_dossiers || dossier.value.result.notified {
            job.upserted_dossiers = true;
            writes.push(Mutation {
                key: ACTIVE.into(),
                expected_revision: Some(active.revision),
                data: Data::Present(serde_json::to_value(&job)?),
            });
        }
        let storage = storage
            .prepare_statement(writes, &self.writer)?
            .execute(c)?;
        Ok(Prepared {
            value: (result, Some(dossier.value)),
            changed: true,
            notification: dossier.notification.combine(storage.notification),
        })
    }
    fn committed((result, state): Self::Value) -> Value {
        if let Some(state) = state {
            state.publish();
        }
        result
    }
    fn isolated_rejection(e: &StoreError) -> bool {
        matches!(
            e.underlying(),
            StoreError::RevisionConflict { .. }
                | StoreError::SessionRevisionConflict { .. }
                | StoreError::InvalidTransition(_)
                | StoreError::SessionNotFound
                | StoreError::StatementRejected { .. }
        )
    }
}

impl Owner {
    pub(crate) async fn drop_discovery_lead(
        &self,
        input: DiscoveryLead,
        operation: &maka_plugin_core::operation::RecoveryRef,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<NativeMutation<DossierRead>, String> {
        let cleaned: String = input
            .text
            .lines()
            .map(|line| line.chars().filter(|c| !c.is_control()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        let mut summary = cleaned.trim().to_owned();
        let paths: Vec<_> = input
            .paths
            .into_iter()
            .map(|p| {
                p.chars()
                    .filter(|c| !c.is_control())
                    .collect::<String>()
                    .trim()
                    .to_owned()
            })
            .filter(|p| !p.is_empty())
            .collect();
        let title = summary
            .lines()
            .next()
            .filter(|s| !s.is_empty())
            .or_else(|| paths.first().map(String::as_str))
            .ok_or("discovery_lead_empty")?
            .chars()
            .filter(|c| !c.is_control())
            .take(96)
            .collect::<String>();
        for path in paths {
            if !summary.is_empty() {
                summary.push('\n');
            }
            summary.push_str(&path);
        }
        let topic_id = TopicId(format!("lead-{}", self.operation_id(operation)));
        let state = self.discovery.upsert_statement(
            DossierUpsert {
                topic_id: topic_id.clone(),
                expected_revision: Some(0),
                title,
                signal: maka_agent_facts::discovery::DossierSignal::Yellow,
                priority_weight: 100.,
                window_at: None,
                summary_md: summary,
                change_note: None,
                artifacts: vec![],
                replace_artifacts: false,
                choices: None,
                linked_task_ids: None,
            },
            None,
            if let Some(id) = self.bot.session() {
                let session = self.session(&id).await?;
                Some(
                    serde_json::to_value(DossierOrigin {
                        workspace: session.configuration.workspace,
                        binding: session.configuration.binding,
                    })
                    .map_err(reason)?,
                )
            } else {
                None
            },
            UnixMillis(now() as i64),
        );
        Ok(NativeMutation::Commit {
            value: DossierRead { topic_id },
            change: self.message_writer(scope)?.prepare(state),
        })
    }
    pub(crate) async fn open_dossier_thread(
        self: &Arc<Self>,
        query: DossierThreadOpen,
        operation: &maka_plugin_core::operation::RecoveryRef,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<NativeMutation<DossierThread>, String> {
        // Retain the topic's opening order through the first binding transaction.
        let opening = tokio::select! {
            guard = self.runs.dossier_opening(&query.topic_id.0) => Arc::new(guard),
            _ = scope.cancellation.cancelled() => return Err("agent_work_cancelled".into()),
        };
        let dossier = self
            .discovery
            .get_dossier(query.topic_id)
            .await
            .map_err(reason)?
            .ok_or("discovery_topic_missing")?;
        if let Some(session_id) = dossier.thread_session_id {
            drop(opening);
            if self.session(&session_id).await?.archived {
                return Err("session_archived".into());
            }
            return Ok(NativeMutation::Returned(DossierThread { session_id }));
        }
        let source = self
            .discovery
            .source_workspace::<DossierOrigin>(dossier.topic_id.clone())
            .await
            .map_err(reason)?;
        let workspace = match source {
            Some(src)
                if self
                    .store
                    .workspace_binding::<Workspace>(src.binding.id)
                    .await
                    .map_err(reason)?
                    .is_some_and(|b| b.stamp() == src.binding && b.workspace == src.workspace)
                    && self.project_accepts_session(&src.workspace).await?
                    && workspace::validate(
                        &self.workspace_roots,
                        &src.workspace,
                        &self.managed_worktrees,
                    )
                    .await
                    .is_ok() =>
            {
                Some((src.workspace, src.binding))
            }
            _ => None,
        };
        let bot = self.bot.session();
        let (selection, backend, incognito) = if let Some(id) = bot {
            let cfg = self.session(&id).await?.configuration;
            (
                WorkspaceSelection::Session { session_id: id },
                cfg.backend,
                cfg.incognito,
            )
        } else if let Some((source, _)) = &workspace {
            (
                WorkspaceSelection::Directory {
                    path: source.path.clone(),
                },
                None,
                false,
            )
        } else {
            (
                self.default_bot_workspace()
                    .await?
                    .ok_or("discovery_thread_workspace_unavailable")?,
                None,
                false,
            )
        };
        let operation = operation.clone();
        self.resource_work(scope, move |owner, scope| {
            Box::pin(async move {
                let create = |selection: WorkspaceSelection| Create {
                    incognito,
                    kind: SessionKind::Agent,
                    preset_id: None,
                    backend: backend.clone(),
                    automatic_title: false,
                    tools: None,
                    title: dossier.title.clone(),
                    labels: vec![],
                    workspace: selection,
                };
                let purpose = |workspace| creation::Purpose::Dossier {
                    opening: opening.clone(),
                    topic: dossier.topic_id.clone(),
                    workspace,
                };
                let fallback = workspace.is_some();
                let mut prepared = owner
                    .create_inner(create(selection), &operation, &scope, purpose(workspace))
                    .await?;
                if fallback
                    && matches!(
                        prepared,
                        creation::PreparedCreation::Rejected(Rejection::WorkspaceUnavailable)
                    )
                {
                    let fallback = if let Some(id) = owner.bot.session() {
                        WorkspaceSelection::Session { session_id: id }
                    } else {
                        owner
                            .default_bot_workspace()
                            .await?
                            .ok_or("discovery_thread_workspace_unavailable")?
                    };
                    prepared = owner
                        .create_inner(create(fallback), &operation, &scope, purpose(None))
                        .await?;
                }
                match prepared {
                    creation::PreparedCreation::Ready(change) => {
                        Ok(NativeMutation::Computed { change })
                    }
                    creation::PreparedCreation::Rejected(reason) => {
                        Err(format!("dossier thread creation rejected: {reason:?}"))
                    }
                }
            })
        })
        .await
    }
}

impl Owner {
    pub(in crate::owner) async fn seed_dossier_input(
        &self,
        session: &str,
        request: &mut maka_agent_state::queue::PreparedRequest,
        summary: &str,
        contents: &mut Vec<maka_agent_state::ContentBlob>,
    ) -> Result<(), String> {
        use maka_agent_facts::input::{QuoteRef, RunInput};
        use maka_agent_state::ContentBlob;
        let bytes = self
            .durable
            .queue()
            .content(
                session.into(),
                request.id.clone(),
                request.spec.input.clone(),
            )
            .await
            .map_err(reason)?;
        let mut input: RunInput = serde_json::from_slice(&bytes).map_err(reason)?;
        let RunInput::Message {
            content,
            source_messages,
            ..
        } = &mut input
        else {
            return Err("discovery_thread_message_required".into());
        };
        let [source] = source_messages.as_mut_slice() else {
            return Err("discovery_thread_source_missing".into());
        };
        let quote = QuoteRef {
            note: None,
            text: summary.to_owned(),
            label: None,
            source_message_id: None,
            source_turn_id: None,
            source: None,
        };
        let quotes = content.quotes.get_or_insert_default();
        if quotes.first() == Some(&quote) {
            return Ok(());
        }
        quotes.insert(0, quote);
        source.message.content = content.clone();
        let source = ContentBlob::json(source).map_err(reason)?;
        let input = ContentBlob::json(&input).map_err(reason)?;
        request.source = source.reference().clone();
        request.spec.input = input.reference().clone();
        contents.extend([source, input]);
        Ok(())
    }
}
