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
    accounting::Outcome,
    context::{ModelClosureProtocol, ModelPurpose},
    durable::{
        ExecutionIdentity, ExternalFinalMessage, ExternalTaskId, Fact, FactId, ModelAttemptId,
        RunId, Terminal, Trigger,
    },
    executor::Output,
    history::HistoryRowAddress,
    input::RunInput,
    model::{ModelFinishReason, ModelPart, TextKind, responses_message_phase},
};
use maka_event_log::StoreError as RootError;
use std::ops::ControlFlow::{self, Break, Continue};

pub(super) const PENDING: &str = "delivered/";
pub(super) const MESSAGE_PREFIX: &str = "host-worker-result/";
const MAX_ANSWER_BYTES: usize = 64 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::owner) struct DeliveryTarget {
    pub message_id: String,
    pub epoch: Option<uuid::Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_binding: Option<uuid::Uuid>,
    pub permission: maka_sandbox::workspace::PermissionBasis,
}

impl DeliveryTarget {
    pub(in crate::owner) fn authorization(&self) -> Result<String, String> {
        let data = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        Ok(maka_agent_facts::artifact::content_digest(&data))
    }
}

pub(super) fn remote_receipt(session: &str, dispatch: &str) -> String {
    format!("worker_receipt/{session}/{dispatch}")
}

pub(super) fn suitable_text(text: &str) -> bool {
    !text.trim().is_empty()
        && text.len() <= MAX_ANSWER_BYTES
        && !(text.contains("maka://") && text.contains("/attachments/"))
        && !text.contains("attachment:")
}

pub(in crate::owner) struct WorkerAnswer {
    pub text: String,
    pub row: HistoryRowAddress,
    pub through: u64,
}

pub(super) struct Publication {
    pub source: BakaWorkerResult,
    pub remote: bool,
    pub worker: String,
    pub caller: RunId,
    pub request_message: String,
    pub permission: maka_sandbox::workspace::PermissionBasis,
    pub revision: u64,
}

pub(in crate::owner) fn delivery_id(worker: &str, run: RunId) -> String {
    format!(
        "{MESSAGE_PREFIX}{}",
        crate::owner::completions::finished_run_identity(worker, run)
    )
}

enum FinalSource<'a> {
    Model(ModelAttemptId),
    External {
        task: ExternalTaskId,
        message: &'a ExternalFinalMessage,
        seen_end: bool,
    },
}

// Scan backwards from the terminal revision. An executor may interleave progress,
// private thinking and unrelated messages, even after the chosen MessageEnd.
struct FinalText<'a> {
    source: FinalSource<'a>,
    first: Option<FactId>,
    bytes: usize,
    parts: Vec<String>,
}

impl<'a> FinalText<'a> {
    fn new(source: FinalSource<'a>) -> Self {
        Self {
            source,
            first: None,
            bytes: 0,
            parts: Vec::new(),
        }
    }

    fn finish(&mut self) -> Option<(FactId, String)> {
        let first = self.first?;
        self.parts.reverse();
        let separator = if matches!(self.source, FinalSource::Model(_)) {
            "\n\n"
        } else {
            ""
        };
        let text = self.parts.join(separator);
        suitable_text(&text).then_some((first, text))
    }

    fn observe(&mut self, id: FactId, fact: Fact) -> ControlFlow<Option<(FactId, String)>> {
        let text = match (&mut self.source, fact) {
            (FinalSource::Model(expected), Fact::ModelAttemptPrepared { attempt, .. })
                if *expected == attempt =>
            {
                return Break(self.finish());
            }
            (FinalSource::Model(expected), Fact::ModelObserved { attempt, part, .. })
                if *expected == attempt =>
            {
                match part {
                    ModelPart::Text {
                        text_kind: TextKind::Text,
                        text,
                        provider_options,
                    } if provider_options
                        .as_deref()
                        .and_then(responses_message_phase)
                        != Some("commentary") =>
                    {
                        text.to_string()
                    }
                    ModelPart::Source { .. } => return Break(None),
                    _ => return Continue(()),
                }
            }
            (
                FinalSource::External {
                    task: expected,
                    message,
                    seen_end,
                },
                Fact::ExternalTaskObserved { task, output, .. },
            ) if *expected == task => match output {
                Output::MessageEnd { message_id }
                    if id == message.end && message.message_id == message_id =>
                {
                    *seen_end = true;
                    return Continue(());
                }
                Output::MessageStart { message_id }
                    if *seen_end && message.message_id == message_id =>
                {
                    return Break(self.finish());
                }
                Output::OutputDelta { message_id, text }
                    if *seen_end && message.message_id == message_id =>
                {
                    text
                }
                _ => return Continue(()),
            },
            _ => return Continue(()),
        };
        if text.is_empty() {
            return Continue(());
        }
        self.bytes = self.bytes.saturating_add(text.len());
        if self.bytes > MAX_ANSWER_BYTES {
            return Break(None);
        }
        self.first = Some(id);
        self.parts.push(text);
        Continue(())
    }
}

impl AppendBakaOutbox {
    pub(super) fn check_delivery(
        &self,
        db: &rusqlite::Connection,
        publication: &Publication,
    ) -> Result<(), RootError> {
        let current = self
            .storage
            .read_in_transaction(db, RECORD_KEY, &self.writer)?
            .map(Registration::from_record)
            .transpose()?
            .and_then(|r| r.session);
        let parent = maka_event_log::sessions::read_visible_session::<StoredSessionConfiguration>(
            db,
            &self.session,
        )?
        .filter(|s| !s.archived);
        let (revision, watch) =
            self.read_optional::<wake::Watch>(db, &wake::watch_key(&publication.worker))?;
        let valid = match watch.filter(|w| w.mode == WorkMode::Delegated) {
            Some(watch) => match watch.remote {
                Some(remote) => {
                    remote.manager_session_id == self.session
                        && !remote.snapshot.member.archived
                        && remote.snapshot.member.root_id == publication.source.root_id
                        && remote.snapshot.member.session_id == publication.source.session_id
                }
                None => maka_event_log::sessions::read_visible_session::<serde::de::IgnoredAny>(
                    db,
                    &publication.worker,
                )?
                .is_some_and(|s| !s.archived),
            },
            None => false,
        };
        if current.as_ref() != Some(&self.session)
            || !valid
            || revision != Some(publication.revision)
            || parent
                .and_then(|s| crate::owner::resolve_session(s).ok())
                .is_none_or(|s| s.configuration.permission_basis() != publication.permission)
            || !maka_agent_state::queue::accepts_worker_result(
                db,
                &self.session,
                publication.caller,
                &publication.request_message,
            )?
        {
            return Err(RootError::InvalidTransition(
                "Worker delivery target changed".into(),
            ));
        }
        Ok(())
    }
}

impl Owner {
    pub(crate) async fn delivered_worker_text(
        &self,
        scope: &maka_capabilities::call::Scope,
        session: &str,
        message_id: &str,
    ) -> Result<String, String> {
        let caller = scope
            .identity
            .agent()
            .filter(|a| a.session_id == session && !a.is_automation())
            .ok_or("agent_history_field_invalid")?;
        if !message_id.starts_with(MESSAGE_PREFIX) || !self.baka.is(session) {
            return Err("agent_history_field_invalid".into());
        }
        let view = self
            .session_run(session, caller.run_id)
            .await?
            .ok_or("agent_history_field_invalid")?;
        let input: RunInput = self
            .run_content(view.run, &view.spec.input)
            .await
            .map_err(|e| e.to_string())?;
        let RunInput::Message {
            source_messages, ..
        } = input
        else {
            return Err("agent_history_field_invalid".into());
        };
        if source_messages.is_empty()
            || source_messages
                .iter()
                .any(|m| m.message.origin.is_some() || m.from_channel)
        {
            return Err("agent_history_field_invalid".into());
        }
        let call = self
            .baka
            .read::<Call>(&call_key(session, message_id))
            .await
            .map_err(|e| e.to_string())?
            .1
            .filter(|c| c.message_id == message_id)
            .ok_or("agent_history_field_invalid")?;
        self.baka
            .outbox_message(session, call.first)
            .await?
            .filter(|m| m.message_id == message_id && m.worker_result.is_some())
            .map(|m| m.text)
            .ok_or_else(|| "agent_history_field_invalid".into())
    }

    pub(in crate::owner) async fn worker_delivery_target(
        &self,
        caller: &ExecutionIdentity,
        worker: &str,
    ) -> Result<DeliveryTarget, String> {
        if !self.baka.is(&caller.session_id) || caller.is_automation() {
            return Err("Only Baka can deliver an answer from its delegated worker".into());
        }
        let target = self.current_delivery_target(caller, worker).await?;
        target.ok_or_else(|| {
            "A single chat request and a delegated worker are required. Use notify_caller.".into()
        })
    }

    pub(super) async fn current_delivery_target(
        &self,
        caller: &ExecutionIdentity,
        worker: &str,
    ) -> Result<Option<DeliveryTarget>, String> {
        let Some(watch) = self
            .baka
            .read::<wake::Watch>(&wake::watch_key(worker))
            .await
            .map_err(|e| e.to_string())?
            .1
            .filter(|w| w.mode == WorkMode::Delegated)
        else {
            return Ok(None);
        };
        let Some(view) = self
            .session_run(&caller.session_id, caller.run_id)
            .await?
            .filter(|v| !v.stopped)
        else {
            return Ok(None);
        };
        let Trigger::Message { message_id } = &view.spec.trigger else {
            return Ok(None);
        };
        let input: RunInput = self
            .run_content(view.run, &view.spec.input)
            .await
            .map_err(|e| e.to_string())?;
        if let RunInput::Message {
            source_messages, ..
        } = input
            && let [original] = source_messages.as_slice()
            && original.message.message_id == *message_id
            && original.message.origin.is_none()
            && !original.from_channel
            && view.spec.turn_id == caller.turn_id
            && self
                .durable
                .queue()
                .sole_delivery(&caller.session_id, view.run, message_id)
                .await
                .map_err(|e| e.to_string())?
        {
            return Ok(Some(DeliveryTarget {
                message_id: message_id.clone(),
                epoch: watch.delivery_epoch,
                remote_binding: watch
                    .remote
                    .as_ref()
                    .filter(|r| {
                        r.manager_session_id == caller.session_id && !r.snapshot.member.archived
                    })
                    .map(|r| r.binding_id),
                permission: view.spec.permission_basis,
            }));
        }
        Ok(None)
    }

    pub(in crate::owner) async fn delivery_authorized(
        &self,
        worker: &str,
        caller: &ExecutionIdentity,
        target: &DeliveryTarget,
        revision: u64,
    ) -> Result<bool, String> {
        let parent = self.session(&caller.session_id).await?;
        if parent.archived || parent.configuration.permission_basis() != target.permission {
            return Ok(false);
        }
        let (actual, watch) = self
            .baka
            .read::<wake::Watch>(&wake::watch_key(worker))
            .await
            .map_err(|e| e.to_string())?;
        Ok(actual == Some(revision)
            && watch
                .is_some_and(|w| w.mode == WorkMode::Delegated && w.delivery_epoch == target.epoch))
    }

    pub(in crate::owner) async fn final_worker_answer(
        &self,
        worker: &str,
        run: RunId,
        message_id: &str,
    ) -> Result<Option<WorkerAnswer>, String> {
        let Some(view) = self.session_run(worker, run).await? else {
            return Ok(None);
        };
        if view.terminal != Some(Terminal::Completed)
            || view.stopped
            || view.cancelled_by_risk
            || view.output_limit_continuations != 0
            || !self
                .durable
                .queue()
                .sole_delivery(worker, run, message_id)
                .await
                .map_err(|e| e.to_string())?
            || !self
                .durable
                .artifacts()
                .list_produced_for_run(
                    maka_agent_state::artifacts::SessionScope {
                        owner: self.run_owner(),
                        session: worker.into(),
                    },
                    run,
                )
                .await
                .map_err(|e| e.to_string())?
                .is_empty()
        {
            return Ok(None);
        }
        let source = if let Some(task) = &view.external {
            let Some(final_message) = task
                .closed
                .as_ref()
                .filter(|end| end.outcome == Terminal::Completed && end.diagnostic.is_none())
                .and_then(|end| end.final_message.as_ref())
            else {
                return Ok(None);
            };
            FinalSource::External {
                task: task.task,
                message: final_message,
                seen_end: false,
            }
        } else {
            let Some(attempt_id) = view.current_attempt else {
                return Ok(None);
            };
            let Some(attempt) = view.attempts.get(&attempt_id) else {
                return Ok(None);
            };
            if attempt.has_tools
                || attempt.closed.as_ref().is_none_or(|end| {
                    end.outcome != Outcome::Success
                        || end.diagnostic.is_some()
                        || !serde_json::from_value::<ModelClosureProtocol>(end.protocol.clone())
                            .is_ok_and(|p| {
                                p.finish_reason == ModelFinishReason::Stop
                                    && p.summary.is_none()
                                    && p.compaction.is_none()
                            })
                })
                || self
                    .durable
                    .request(run, attempt.step)
                    .await
                    .map_err(|e| e.to_string())?
                    .accounting
                    .purpose
                    != ModelPurpose::Main
            {
                return Ok(None);
            }
            FinalSource::Model(attempt_id)
        };
        let mut answer = FinalText::new(source);
        let mut terminal = None;
        let mut end = view.revision;
        let (fact, text) = 'scan: loop {
            if end == 0 {
                return Ok(None);
            }
            let start = end.saturating_sub(64);
            let records = self
                .durable
                .history(run, start, (end - start) as u32)
                .await
                .map_err(|e| e.to_string())?;
            for record in records.into_iter().rev() {
                if matches!(
                    &record.fact,
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        ..
                    }
                ) {
                    terminal = Some(record.id);
                }
                if let Break(result) = answer.observe(record.id, record.fact) {
                    let Some(value) = result else { return Ok(None) };
                    break 'scan value;
                }
            }
            end = start;
        };
        let history = self
            .durable
            .session_history(self.run_owner(), worker.to_owned());
        let cut = history.capture().await.map_err(|e| e.to_string())?;
        let Some(sequence) = history
            .fact_sequence(&cut, run, fact)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(None);
        };
        // A row lookup also includes adjacent history. Freeze the upper bound at
        // this Run even when the Worker has started another task before publication.
        let Some(terminal) = terminal else {
            return Ok(None);
        };
        let Some(through) = history
            .fact_sequence(&cut, run, terminal)
            .await
            .map_err(|e| e.to_string())?
            .filter(|n| *n >= sequence)
        else {
            return Ok(None);
        };
        Ok(Some(WorkerAnswer {
            text,
            through,
            row: HistoryRowAddress::Live {
                sequence,
                fact,
                item_index: 0,
            },
        }))
    }

    pub(in crate::owner) async fn publish_worker_answer(
        &self,
        caller: &ExecutionIdentity,
        target: &DeliveryTarget,
        revision: u64,
        source: BakaWorkerResult,
        text: String,
    ) -> Result<(), String> {
        let publication = self.prepare_worker_answer(caller, target, revision, source, text)?;
        publication
            .writer
            .clone()
            .write(publication)
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub(super) fn prepare_worker_answer(
        &self,
        caller: &ExecutionIdentity,
        target: &DeliveryTarget,
        revision: u64,
        source: BakaWorkerResult,
        text: String,
    ) -> Result<AppendBakaOutbox, String> {
        let worker = self.member_key(&WorkMemberRef {
            root_id: source.root_id.clone(),
            session_id: source.session_id.clone(),
        });
        let message_id = delivery_id(&worker, source.run_id);
        let writer = self.store.data_writer().map_err(|e| e.to_string())?;
        let fingerprint = hex::encode(Sha256::digest(text.as_bytes()));
        Ok(AppendBakaOutbox {
            storage: self.baka.storage.clone(),
            changed: self.baka.changed.clone(),
            writer,
            artifacts: self.durable.artifacts(),
            copies: vec![],
            session: caller.session_id.clone(),
            turn: caller.turn_id.clone(),
            proactive: false,
            message_id,
            fingerprint,
            messages: vec![RecordedBakaMessage {
                text,
                attachments: vec![],
                choices: None,
                handoff: None,
                reply_to_message_id: Some(target.message_id.clone()),
            }],
            at: now() as i64,
            discovery: None,
            delivery: Some(Publication {
                remote: target.remote_binding.is_some(),
                source,
                worker,
                caller: caller.run_id,
                request_message: target.message_id.clone(),
                permission: target.permission,
                revision,
            }),
        })
    }
}

#[test]
fn worker_delivery_respects_the_external_final_message_across_interleaved_deltas() {
    let task = ExternalTaskId::new();
    let other = ExternalTaskId::new();
    let first = FactId::new();
    let boundary = ExternalFinalMessage {
        message_id: "answer".into(),
        end: FactId::new(),
    };
    let stream = || {
        FinalText::new(FinalSource::External {
            task,
            message: &boundary,
            seen_end: false,
        })
    };
    let output = |task, output| Fact::ExternalTaskObserved {
        task,
        index: 0,
        output,
        model_time_ms: None,
    };
    let delta = |message_id: &str, text: &str| Output::OutputDelta {
        message_id: message_id.into(),
        text: text.into(),
    };
    let start = || Output::MessageStart {
        message_id: boundary.message_id.clone(),
    };
    let end = || Output::MessageEnd {
        message_id: boundary.message_id.clone(),
    };
    let mut scan = stream();
    assert!(
        scan.observe(FactId::new(), output(task, delta("answer", "late")))
            .is_continue()
    );
    assert!(
        scan.observe(boundary.end, output(task, end()))
            .is_continue()
    );
    for (source, part) in [
        (task, delta("answer", "    second\n")),
        (task, delta("progress", "working")),
        (other, delta("answer", "unrelated")),
        (
            task,
            Output::ThinkingDelta {
                message_id: "answer".into(),
                text: "private".into(),
            },
        ),
    ] {
        assert!(
            scan.observe(FactId::new(), output(source, part))
                .is_continue()
        );
    }
    assert!(
        scan.observe(first, output(task, delta("answer", "first\n")))
            .is_continue()
    );
    assert_eq!(
        scan.observe(FactId::new(), output(task, start())),
        Break(Some((first, "first\n    second\n".into())))
    );

    let mut missing = stream();
    assert!(
        missing
            .observe(FactId::new(), output(task, end()))
            .is_continue()
    );
    assert!(
        missing
            .observe(first, output(task, delta("answer", "not final")))
            .is_continue()
    );
    assert!(
        missing
            .observe(FactId::new(), output(task, start()))
            .is_continue()
    );

    let mut oversized = stream();
    assert!(
        oversized
            .observe(boundary.end, output(task, end()))
            .is_continue()
    );
    let text = "中".repeat(MAX_ANSWER_BYTES / 3 + 1);
    assert_eq!(
        oversized.observe(first, output(task, delta("answer", &text))),
        Break(None)
    );
}
