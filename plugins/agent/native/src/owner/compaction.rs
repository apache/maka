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

use super::send::NativeMutation;
use super::*;
use maka_agent_facts::{
    durable::{RunId, UnixMillis},
    input::RunInput,
};
use maka_capabilities::call::Scope;

pub(crate) const TOOL: &str = "CompactContext";

pub(super) fn tool() -> maka_agent_facts::tools::ToolRegistration {
    use maka_agent_facts::tools::*;
    ToolRegistration {
        definition: ToolDefinition {
            name: TOOL.into(), provider: None, freeform: None, output_schema: None,
            description: "Summarize earlier work at a natural break and continue from the checkpoint after the current tool batch settles.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "prompt": {"type": "string", "description": "What this checkpoint should prioritize retaining. Applies only to this compaction."},
                    "resumeModel": {
                        "type": "object",
                        "description": "Choose a connectionId and modelId from ModelList to take over after a successful checkpoint and handle later messages. Omit to keep the current model.",
                        "properties": {"connectionId": {"type":"string","minLength":1}, "modelId":{"type":"string","minLength":1}},
                        "required":["connectionId","modelId"], "additionalProperties":false
                    }
                },
                "additionalProperties": false
            }),
        },
        nesting: ToolNesting::DirectOnly,
        semantics: ToolSemantics::Parallel,
        handler: ToolHandler::Immediate(Arc::new(CompactContext)),
    }
}

struct CompactContext;
impl maka_agent_facts::tools::ToolExecutor for CompactContext {
    fn names(&self) -> Vec<String> {
        vec![TOOL.into()]
    }

    fn invoke(
        &self,
        _: String,
        _: serde_json::Value,
        _: CancellationToken,
    ) -> maka_agent_facts::tools::ToolFuture {
        Box::pin(async { Ok(serde_json::json!({"status":"requested"})) })
    }
}

pub(super) fn model_thinking_level(
    configuration: &ResolvedConfiguration,
) -> Option<maka_agent_facts::execution::ThinkingLevel> {
    match &configuration.backend {
        Some(BackendPreference::Model { thinking_level, .. }) => *thinking_level,
        _ => None,
    }
}

impl Owner {
    pub(super) fn effective_compaction_prompt(
        &self,
        prompt: Option<&str>,
        snapshot: &RuntimePolicySnapshot,
        language: Language,
        is_baka: bool,
    ) -> String {
        prompt
            .or(snapshot.policy.compaction_prompt.as_deref())
            .unwrap_or_else(|| {
                if is_baka {
                    maka_agent_facts::context::default_baka_compaction_prompt(language)
                } else {
                    maka_agent_facts::context::default_compaction_prompt(language)
                }
            })
            .into()
    }

    pub async fn compaction_prompt(&self, input: SessionRead) -> Result<CompactionPrompt, String> {
        let session = self.session(&input.session_id).await?;
        let snapshot = self
            .configuration
            .runtime_policy()
            .await
            .map_err(|_| "agent_configuration_unavailable")?;
        let language = self.resolve_language(&snapshot);
        let is_baka = self.is_baka_memory_session(&input.session_id);
        Ok(CompactionPrompt {
            revision: session.revision,
            prompt: session.configuration.compaction_prompt.clone(),
            compaction_prompt: self.effective_compaction_prompt(
                session.configuration.compaction_prompt.as_deref(),
                &snapshot,
                language,
                is_baka,
            ),
            default_compaction_prompt: self
                .effective_compaction_prompt(None, &snapshot, language, is_baka),
        })
    }

    pub async fn set_compaction_prompt(
        self: &Arc<Self>,
        input: SetCompactionPrompt,
        _operation: &maka_plugin_core::operation::RecoveryRef,
    ) -> Result<NativeMutation<MetadataResult>, String> {
        let ordered = Arc::new(self.runs.ordered(&input.session_id).await);
        let rejected = |reason| {
            Ok(NativeMutation::Returned(MetadataResult::Rejected {
                reason,
            }))
        };
        if self.compaction_busy(&input.session_id).await? {
            return rejected(Rejection::Busy);
        }
        if self.runs.state().await.closing {
            return rejected(Rejection::Closed);
        }
        if !self.owns(&input.session_id) {
            return rejected(Rejection::SessionUnavailable);
        }
        let record = self
            .canonical_catalog()?
            .record(&input.session_id)
            .await
            .map_err(|error| error.to_string())?
            .ok_or("agent_session_unavailable")?;
        if record.metadata.archived {
            return rejected(Rejection::SessionUnavailable);
        }
        if record.metadata.revision != input.expected_revision {
            return Ok(NativeMutation::Returned(MetadataResult::RevisionConflict {
                expected: input.expected_revision,
                actual: record.metadata.revision,
            }));
        }
        self.prepare_configuration(record, ordered, None, move |configuration| {
            configuration.compaction_prompt = input.prompt;
            Ok(())
        })
        .await
    }

    pub async fn compact(
        self: &Arc<Self>,
        input: Compact,
        operation: &maka_plugin_core::operation::RecoveryRef,
        parent: &Scope,
    ) -> Result<NativeMutation<CompactResult>, String> {
        let ordered = self.runs.session(&input.session_id).await;
        let rejected = |reason| Ok(NativeMutation::Returned(CompactResult::Rejected { reason }));
        if ordered.state().await.closing || self.stop.is_cancelled() {
            return rejected(CompactRejection::Closed);
        }
        let session = self.session(&input.session_id).await?;
        if session.archived {
            return rejected(CompactRejection::Archived);
        }
        if self.compaction_busy(&input.session_id).await?
            || !self
                .durable
                .queue()
                .read(input.session_id.clone())
                .await
                .map_err(|error| error.to_string())?
                .entries
                .iter()
                .all(|entry| matches!(entry.placement, maka_agent_state::queue::Placement::Held))
        {
            return rejected(CompactRejection::Busy);
        }
        if matches!(
            session.configuration.backend,
            Some(BackendPreference::Executor { .. })
        ) {
            return rejected(CompactRejection::BackendUnavailable);
        }
        if workspace::validate(&session.configuration.workspace, &self.managed_worktrees)
            .await
            .is_err()
        {
            return rejected(CompactRejection::WorkspaceChanged);
        }
        let preference = BackendPreference::model(input.model, input.thinking_level);
        let mut basis = self
            .capture_current_run(
                &input.session_id,
                Some(preference),
                operation.fingerprint.clone(),
                crate::owner::send::PinCapture::None,
                parent,
            )
            .await?;
        basis.tool_discovery = false;
        if let Some(prompt) = input.prompt {
            basis.compaction_prompt = Some(prompt);
        }
        let identity = ExecutionIdentity {
            session_id: input.session_id,
            turn_id: format!("t_{}", self.operation_id(operation)),
            run_id: RunId::new(),
        };
        let (spec, contents) = self
            .freeze_operation_spec(
                &identity,
                &basis,
                RunInput::ContextCompact {
                    request_fingerprint: operation.fingerprint.clone(),
                },
                parent,
            )
            .await?;
        let admission = maka_agent_state::Admission::with_identity(
            identity.run_id,
            spec,
            UnixMillis(now().try_into().map_err(|_| "invalid clock")?),
            contents,
        );
        let execution =
            super::execution::project(&admission.preview().map_err(|error| error.to_string())?);
        Ok(NativeMutation::Commit {
            value: CompactResult::Started { execution },
            change: self.durable.prepare_admission(admission),
        })
    }

    async fn compaction_busy(&self, session: &str) -> Result<bool, String> {
        let Some(run) = self
            .durable
            .latest_run(session.to_owned())
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(false);
        };
        Ok(self
            .session_run(session, run)
            .await?
            .is_some_and(|view| view.terminal.is_none()))
    }
}

impl super::driver::NativeDriver {
    pub(super) async fn resume_after_checkpoint(
        &self,
        view: &maka_agent_state::fold::RunView,
        baseline: maka_agent_state::ContentBlob,
        target: ModelSelection,
    ) -> Result<(), maka_agent_engine::RunError> {
        use maka_agent_engine::RunError;
        use maka_agent_facts::durable::{BackendSpec, Trigger};
        use maka_agent_state::{Admission, ContentBlob};

        let session = &view.spec.session_id;
        let owner = &self.owner;
        let root = owner.store.owned_root()?;
        let metadata = owner
            .mutable_session(session)
            .await
            .map_err(RunError::InvalidInput)?;
        let thinking = model_thinking_level(&metadata.configuration);
        let source = crate::model::Source::select(
            owner.configuration.clone(),
            owner.catalog.clone(),
            owner.credentials.clone(),
            target.clone(),
            thinking,
            session.clone(),
            owner.revision.clone(),
        )
        .await?;
        let model = ContentBlob::json(&source.accepted)?;
        let input = ContentBlob::json(&RunInput::CheckpointHandoff { source: view.run })?;
        let (mcp, _) = self
            .access
            .current_model_tools(&metadata.configuration.workspace)?;
        let mut selection: crate::tools::SelectionSnapshot = owner
            .run_content(view.run, &view.spec.tool_selection)
            .await?;
        let target_tools = owner.select_catalog_tools(
            &mcp.tools,
            Some(session),
            view.spec.allowed_tools.as_deref(),
            source.accepted.editing_tools,
        );
        // The handoff uses the target's editing tools and has no original user message to mark.
        let edit = |name: &str| owner.editing_tools.iter().any(|(tool, _)| tool == name);
        let keep = |name: &str| !edit(name);
        selection.definitions.retain(|tool| keep(&tool.name));
        selection.direct_only.retain(|name| keep(name));
        selection.definitions.extend(
            target_tools
                .definitions()
                .filter(|tool| edit(&tool.name))
                .cloned(),
        );
        selection.direct_only.extend(
            target_tools
                .direct_only_names()
                .into_iter()
                .filter(|name| edit(name)),
        );
        selection.definitions.sort_by(|a, b| a.name.cmp(&b.name));
        let tools = ContentBlob::json(&selection)?;
        let _ = metadata;
        let writer = self.access.data_writer().map_err(RunError::InvalidInput)?;
        let mut memory = owner
            .capture_baka_memory_projection(session, true, true)
            .await
            .map_err(RunError::InvalidInput)?;
        let admission_kind = if memory.is_some() {
            maka_agent_facts::memory::MemoryAdmission::Enabled
        } else {
            maka_agent_facts::memory::MemoryAdmission::Unknown
        };
        if let Some(captured) = &memory
            && !captured.is_empty()
        {
            let target_catalog = target_tools.as_catalog();
            let target_catalog = target_catalog.select(|name| {
                selection.direct_only.contains(name) == target_catalog.is_direct_only(name)
                    && selection
                        .definitions
                        .binary_search_by(|tool| tool.name.as_str().cmp(name))
                        .is_ok()
            });
            let system: Option<SystemPrompt> = owner
                .run_content(view.run, &view.spec.system_prompt)
                .await?;
            let fitted = captured
                .fit_for_admitted_window(
                    source.accepted.input_limit,
                    system.as_ref(),
                    owner.tool_catalog.fixed_schema_tokens(
                        &source.accepted,
                        view.spec.tool_discovery,
                        self.access.resources_only(),
                        &target_catalog,
                    ),
                )
                .map_err(RunError::InvalidInput)?;
            if fitted.note_index.len() != captured.note_index.len() {
                memory = Some(Arc::new(fitted));
            }
        }
        let memory = memory.as_deref().map(ContentBlob::json).transpose()?;
        let mut spec = view.spec.clone();
        spec.automatic_memory_epoch = None;
        spec.memory_admission = admission_kind;
        spec.memory_projection = memory.as_ref().map(|blob| blob.reference().clone());
        spec.tool_selection = tools.reference().clone();
        spec.trigger = Trigger::CheckpointHandoff { source: view.run };
        spec.input = input.reference().clone();
        spec.backend = BackendSpec::Model {
            binding: source.accepted.binding,
            descriptor: model.reference().clone(),
        };
        let mut contents = vec![input, model, tools];
        contents.extend(memory);
        let admission = Admission::new(
            spec,
            UnixMillis(
                now()
                    .try_into()
                    .map_err(|_| RunError::Internal("invalid clock".into()))?,
            ),
            contents,
        );
        let _ordered = owner.runs.ordered(session).await;
        if metadata.archived
            || metadata.configuration.permission_basis() != view.spec.permission_basis
        {
            return Err(RunError::InvalidInput(
                "Session workspace or availability changed before model handoff".into(),
            ));
        }
        let statement = self
            .state
            .checkpoint_handoff(self.access.claim(), view.into(), baseline, admission)
            .await?;
        owner
            .store
            .write_session_metadata_with(
                session,
                metadata.revision,
                move |settings: &mut StoredSessionConfiguration| {
                    settings.backend = Some(BackendPreference::model(target, thinking));
                    Ok(())
                },
                &writer,
                statement,
            )
            .await?;
        root.capability_source_changed();
        Ok(())
    }
}

#[cfg(test)]
#[tokio::test]
async fn pre_turn_checkpoint_replays_open_choices_once() {
    use super::{
        baka::{DISMISS_CHOICE, SLEEP, format_open_choices},
        settings_test_support::{Boundary, Script, mock_ai, reply, tool_call},
    };
    use maka_agent_facts::{
        context::{CheckpointMode, CompactedContext},
        message::MessageOrigin,
    };
    use maka_mock_ai::{FinishReason, NormalizedRole, TurnPlan, Usage};
    use serde_json::json;

    const SUMMARY: &str = "Release discussion summarized.";
    const DISMISS: &str = "Dismiss the card";
    for already_projected in [true, false] {
        let (record, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let mock = mock_ai(Arc::new(Script::default()), move |_, request, n| {
            let users: Vec<_> = request
                .messages
                .into_iter()
                .filter(|m| m.role == NormalizedRole::User)
                .map(|m| m.text)
                .collect();
            if n > 0 {
                record.send(users).unwrap();
            }
            async move {
                let sleep = |args, tokens| {
                    Some(
                        TurnPlan::new()
                            .push_tool_call(format!("sleep{n}"), SLEEP, args)
                            .with_usage(Usage::new(tokens, 8))
                            .finish(FinishReason::ToolCalls),
                    )
                };
                match n {
                    0 => sleep(
                        json!({"reply": {
                            "messageId": "release",
                            "messages": [{"choices": {
                                "id": "publish", "prompt": "Ready?",
                                "options": [{"id": "yes", "label": "Yes"}]
                            }}]
                        }}),
                        if already_projected { 25 } else { 120_000 },
                    ),
                    1 if already_projected => sleep(json!({}), 120_000),
                    _ if request.tools.is_empty() => reply(SUMMARY),
                    _ if n == 2 + usize::from(already_projected) => {
                        tool_call("dismiss".into(), DISMISS_CHOICE, json!({"id":"publish"}))
                    }
                    _ => sleep(json!({}), 25),
                }
            }
        })
        .await;
        let fx = Boundary::open(mock, true).await;
        let opened = fx.mutate("openBaka", json!({})).await;
        let session = opened["sessionId"].as_str().unwrap();
        let send = async |message: &str| {
            let sent = fx
                .send(session, json!({"message":message, "backend":fx.backend()}))
                .await;
            fx.wait_done(session, &sent).await;
        };
        send("Prepare release").await;
        let cards = fx.owner.baka.open_choices(session).await.unwrap();
        assert_eq!(cards.len(), 1);
        let body = format_open_choices(&cards);
        if already_projected {
            send("Keep it open").await;
            let previous = requests.try_recv().unwrap();
            assert!(previous.iter().any(|s| s.ends_with(&body)));
        }
        send(DISMISS).await;
        assert!(
            fx.owner
                .baka
                .open_choices(session)
                .await
                .unwrap()
                .is_empty()
        );
        let run = fx.owner.latest_session_run(session).await.unwrap().unwrap();
        let checkpoint: CompactedContext = fx
            .owner
            .run_content(run.run, run.baseline.as_ref().unwrap())
            .await
            .unwrap();
        assert_eq!(checkpoint.checkpoint.mode, CheckpointMode::PreTurn);
        assert_eq!(run.spec.work_facts_delta.is_none(), already_projected);
        assert_eq!(
            checkpoint.work_facts_delta.as_deref(),
            already_projected.then_some(body.as_str())
        );
        let expected = MessageOrigin::WorkFactsDelta {}.prompt_header(run.spec.language) + &body;
        let summary = requests.try_recv().unwrap();
        assert!(summary.iter().all(|s| !s.contains(DISMISS)));
        for _ in 0..2 {
            let users = requests.try_recv().unwrap();
            let summary = users.iter().position(|s| s.contains(SUMMARY)).unwrap();
            let mut cards = users.iter().filter(|s| s.contains("<open_choices>"));
            assert_eq!(cards.next(), Some(&expected));
            assert_eq!(cards.next(), None);
            assert!(users[summary + 1 + usize::from(already_projected)].contains(DISMISS));
        }
        fx.shutdown().await;
    }
}

#[cfg(test)]
#[tokio::test]
async fn mid_turn_checkpoint_preserves_open_choices_after_dismissal() {
    use super::{
        baka::{DISMISS_CHOICE, SEND_USER, SLEEP},
        settings_test_support::{Boundary, Script, mock_ai, reply, tool_call},
    };
    use maka_agent_api::contract::BakaOpenChoice;
    use maka_agent_facts::{context::CompactedContext, message::MessageOrigin};
    use maka_mock_ai::{NormalizedRole, TurnPlan, context_overflow_error};
    use serde_json::json;

    let (record, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let mock = mock_ai(Arc::new(Script::default()), move |_, request, n| {
        let users: Vec<_> = request
            .messages
            .into_iter()
            .filter(|m| m.role == NormalizedRole::User)
            .map(|m| m.text)
            .collect();
        record.send(users).unwrap();
        async move {
            match n {
                0 => tool_call(
                    "send".into(),
                    SEND_USER,
                    json!({
                        "messageId": "release",
                        "messages": [{"choices": {
                            "id": "publish", "prompt": "Ready?",
                            "options": [{"id": "yes", "label": "Yes"}]
                        }}]
                    }),
                ),
                1 => Some(TurnPlan::http_error(context_overflow_error(
                    request.protocol,
                    600_000,
                    512_000,
                ))),
                2 => reply("Release discussion summarized."),
                3 => tool_call("dismiss".into(), DISMISS_CHOICE, json!({"id":"publish"})),
                _ => tool_call(format!("sleep{n}"), SLEEP, json!({})),
            }
        }
    })
    .await;
    let fx = Boundary::open(mock, true).await;
    let opened = fx.mutate("openBaka", json!({})).await;
    let session = opened["sessionId"].as_str().unwrap();
    let sent = fx
        .send(
            session,
            json!({"message":"Prepare release", "backend":fx.backend()}),
        )
        .await;
    fx.wait_done(session, &sent).await;

    assert!(
        fx.owner
            .baka
            .open_choices(session)
            .await
            .unwrap()
            .is_empty()
    );
    let run = fx.owner.latest_session_run(session).await.unwrap().unwrap();
    let checkpoint: CompactedContext = fx
        .owner
        .run_content(run.run, run.baseline.as_ref().unwrap())
        .await
        .unwrap();
    let body = checkpoint.work_facts_delta.unwrap();
    let cards: Vec<BakaOpenChoice> = serde_json::from_str(
        body.strip_prefix("<open_choices>\n")
            .unwrap()
            .strip_suffix("\n</open_choices>")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].sequence, 1);
    assert_eq!(cards[0].choices.id, "publish");
    assert_eq!(cards[0].choices.prompt, "Ready?");
    let expected = MessageOrigin::WorkFactsDelta {}.prompt_header(run.spec.language) + &body;
    for _ in 0..3 {
        let users = requests.try_recv().unwrap();
        assert!(
            users.iter().all(|s| !s.contains("<open_choices>")),
            "{users:?}"
        );
    }
    for _ in 0..2 {
        let users = requests.try_recv().unwrap();
        let summary = users
            .iter()
            .position(|s| s.contains("Release discussion summarized."))
            .unwrap();
        assert_eq!(users[summary + 1], expected);
        assert_eq!(
            users
                .iter()
                .filter(|s| s.contains("<open_choices>"))
                .count(),
            1
        );
    }
    fx.shutdown().await;
}
