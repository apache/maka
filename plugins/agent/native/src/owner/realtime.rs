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
use maka_agent_authority::permissions::Access;
use maka_agent_facts::{
    durable::{CallSpeaker, CallUtterance, Fact, FactId, Terminal, Trigger, UnixMillis},
    input::RunInput,
    tool_call::{ToolCallIdentity, ToolOrigin, ToolSettlement, call_fact_id as fact_id},
    tools::{ToolCallContext, ToolError},
};
use maka_agent_state::{Change, DriverClaim, Head};
use maka_capabilities::call::Scope;
use maka_host_runtime::application::{Attachments, NativeRequest};
use std::sync::Weak;

pub(crate) mod cascade;
pub(crate) mod connection;
mod context;
pub(crate) mod driver;
pub(crate) mod sidecar_asr;
#[cfg(test)]
mod sidecar_asr_tests;
pub(crate) mod stream;
pub use context::*;

#[derive(Clone)]
pub struct Host(pub(super) Weak<Owner>);

pub struct Call {
    owner: Arc<Owner>,
    execution: ExecutionIdentity,
    claim: DriverClaim,
    spec: Arc<RunSpec>,
    actions: Vec<maka_model::ToolDefinition>,
    head: Head,
    closed: bool,
    tools: maka_tools::ToolCatalog,
    desktop: Option<(maka_event_log::root_store::SessionWorkLease, Arc<RunAccess>)>,
    parent: Scope,
    memory: Option<Arc<maka_agent_facts::memory::MemoryProjection>>,
    main: Option<crate::model::AcceptedModel>,
    updates: driver::Updates,
}

pub enum Played {
    Complete,
    Interrupted { aligned_prefix: Option<String> },
}

pub enum FinalSpeech {
    User {
        text: String,
        backchannel: bool,
    },
    Baka {
        text: String,
        played: Played,
        outbox_ref: Option<u64>,
    },
}

impl FinalSpeech {
    fn seal(
        self,
        consequential: bool,
    ) -> Result<Option<(CallSpeaker, String, bool, Option<u64>)>, String> {
        let line = match self {
            Self::User {
                backchannel: true, ..
            } if !consequential => return Ok(None),
            Self::User { text, .. } => (CallSpeaker::User, text, false, None),
            Self::Baka {
                text,
                played: Played::Complete,
                outbox_ref,
            } => (CallSpeaker::Baka, text, false, outbox_ref),
            Self::Baka {
                played:
                    Played::Interrupted {
                        aligned_prefix: None,
                    },
                ..
            } => return Ok(None),
            Self::Baka {
                text,
                played:
                    Played::Interrupted {
                        aligned_prefix: Some(prefix),
                    },
                outbox_ref,
            } => {
                if !text.starts_with(&prefix) {
                    return Err("invalid_playout_alignment".into());
                }
                (CallSpeaker::Baka, prefix, true, outbox_ref)
            }
        };
        Ok((!line.1.trim().is_empty()).then_some(line))
    }
}

fn timestamp() -> UnixMillis {
    UnixMillis(now() as i64)
}
fn failure(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl Owner {
    pub(super) async fn finish_interrupted_calls(&self) -> Result<(), String> {
        for run in self
            .durable
            .interrupted_calls(self.run_owner())
            .await
            .map_err(failure)?
        {
            let claim = self.durable.claim(run).await.map_err(failure)?;
            abort_call(&self.durable, &claim).await?;
        }
        Ok(())
    }
}

async fn abort_call(store: &maka_agent_state::Store, claim: &DriverClaim) -> Result<(), String> {
    let view = store.driver_frontier(claim).await.map_err(failure)?;
    if view.terminal.is_none() {
        store
            .append(
                claim,
                Head::from(&view),
                vec![Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Failed,
                        diagnostic: Some("call_disconnected".into()),
                    },
                    timestamp(),
                )],
                vec![],
            )
            .await
            .map_err(failure)?;
    }
    Ok(())
}

impl Drop for Call {
    fn drop(&mut self) {
        if let Some((lease, _)) = self.desktop.take() {
            lease.finish();
        }
        if self.closed {
            return;
        }
        let claim = self.claim.clone();
        let store = self.owner.durable.clone();
        let baka = self.owner.baka.clone();
        let session = self.execution.session_id.clone();
        self.owner.workers.spawn(async move {
            if let Err(error) = abort_call(&store, &claim).await {
                tracing::error!(%error,"Unable to settle disconnected call");
            } else {
                baka.call_revision
                    .fetch_add(1, std::sync::atomic::Ordering::Release);
                baka.sessions_changed(&session, None);
            }
        });
    }
}

impl Host {
    pub async fn open(
        &self,
        parent: &Scope,
        provider: String,
        model: String,
    ) -> Result<Call, String> {
        let allow_voice_choices = protocol_emits_user_transcript(&provider);
        self.open_call(parent, provider, model, false, allow_voice_choices)
            .await
    }

    async fn open_call(
        &self,
        parent: &Scope,
        provider: String,
        model: String,
        screen_sharing: bool,
        allow_voice_choices: bool,
    ) -> Result<Call, String> {
        let owner = self.0.upgrade().ok_or("agent_closed")?;
        let session = owner.require_work_baka().await?;
        if !matches!(
            parent.identity,
            maka_capabilities::call::Identity::Native
                | maka_capabilities::call::Identity::Remote { .. }
        ) {
            return Err("call_user_action_required".into());
        }
        let turn_id = format!("call_{}", Uuid::new_v4());
        let basis = owner
            .capture_current_run(
                &session,
                None,
                turn_id.clone(),
                send::PinCapture::Realtime {
                    desktop: screen_sharing && owner.tool_catalog.has_desktop(),
                },
                parent,
            )
            .await
            .map_err(String::from)?;
        let budget = owner
            .capture_budget(&session, &basis, &Trigger::Realtime, "")
            .await?;
        let actions = voice_actions(allow_voice_choices);
        let (spec, contents) = owner
            .freeze_run_values(
                &session,
                turn_id.clone(),
                &basis,
                Trigger::Realtime,
                RunInput::Realtime { provider, model },
                budget,
                parent,
            )
            .await?;
        let frozen = owner.selected_tools(&session, &basis, None)?;
        let tools = frozen.as_catalog().select(|name| {
            (baka::TOOLS.contains(&name) && name != baka::SLEEP)
                || (name == "Desktop" && spec.host_capabilities.desktop)
        });
        let parent = parent.clone();
        let workers = owner.workers.clone();
        workers
            .spawn(async move {
                let snapshot = Arc::new(spec.clone());
                let (claim, head) = owner
                    .durable
                    .admit_call(spec, timestamp(), contents)
                    .await
                    .map_err(failure)?;
                let execution = ExecutionIdentity {
                    session_id: session,
                    turn_id,
                    run_id: claim.run(),
                };
                let call = Call {
                    owner,
                    closed: false,
                    execution,
                    claim,
                    head,
                    tools,
                    desktop: None,
                    parent,
                    spec: snapshot,
                    actions,
                    memory: basis.memory,
                    main: basis.model,
                    updates: driver::Updates::default(),
                };
                if call.parent.cancellation.is_cancelled() || call.owner.stop.is_cancelled() {
                    return Err("call_cancelled".to_owned());
                }
                Ok(call)
            })
            .await
            .map_err(failure)?
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DelegateToMainModel {
    pub message: String,
}

#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VoiceChoice {
    pub sequence: u64,
    pub choice_id: String,
    #[schemars(skip)]
    pub utterance_id: FactId,
    pub selected_option_ids: Vec<String>,
    pub note: Option<String>,
}

fn protocol_emits_user_transcript(provider: &str) -> bool {
    use maka_agent_facts::duplex::RealtimeProtocol;
    match provider {
        "openai_live" => RealtimeProtocol::OpenaiLive.emits_user_transcript(),
        "openai_realtime" => RealtimeProtocol::OpenaiRealtime.emits_user_transcript(),
        "gemini_live" => RealtimeProtocol::GeminiLive.emits_user_transcript(),
        "minicpm" => RealtimeProtocol::Minicpm.emits_user_transcript(),
        _ => false,
    }
}

const DELEGATE_TO_MAIN_MODEL_DESCRIPTION: &str = "Queue background work for the main model when the task needs capabilities you do not have directly, such as reading or editing files, writing code, running commands, multi-step research, or background orchestration. Do not delegate direct Desktop actions when Desktop is available unless the user explicitly asks to run them in the background.";

const REALTIME_DESKTOP_DESCRIPTION: &str = "Observe and control a host window or screen. Omit target only to keep operating the currently bound window (or the frontmost window if none is bound yet). To target or switch to a window, pass an app name or a \"w<id>\" obtained from a prior reply, a windows step, or a window_unavailable windows list; never invent a window id. Address controls via @id or [x, y] logical pixels (inspect rect is [x, y, w, h]). Steps run in order and stop on window changes. Pass observation to guard clicks, and set observe=none when the live screen suffices.";

pub(super) fn delegate_to_main_model_action() -> maka_model::ToolDefinition {
    action::<DelegateToMainModel>("DelegateToMainModel", DELEGATE_TO_MAIN_MODEL_DESCRIPTION)
}

fn adapt_realtime_tool(
    def: &maka_agent_facts::tools::ToolDefinition,
) -> maka_model::ToolDefinition {
    let mut tool = def.clone();
    if tool.name == "Desktop" {
        tool.description = REALTIME_DESKTOP_DESCRIPTION.into();
    }
    tool
}

fn voice_actions(allow_voice_choices: bool) -> Vec<maka_model::ToolDefinition> {
    let mut tools = vec![delegate_to_main_model_action()];
    if allow_voice_choices {
        tools.push(action::<VoiceChoice>(
            "RespondBakaChoice",
            "Submit a choice card explicitly confirmed in the user's latest spoken utterance. If this tool fails due to transcription error, timeout, or empty transcript, inform the user briefly and ask them to click the option in the UI instead of retrying blindly.",
        ));
    }
    tools
}

#[test]
fn realtime_voice_choices_follow_user_transcript_capability() {
    let offered = |allow_voice_choices| {
        voice_actions(allow_voice_choices)
            .iter()
            .any(|t| t.name == "RespondBakaChoice")
    };
    assert!(!offered(false));
    assert!(offered(true));
    let delegate = voice_actions(false)
        .into_iter()
        .find(|t| t.name == "DelegateToMainModel")
        .expect("DelegateToMainModel offered");
    assert!(delegate.description.contains("reading or editing files"));
    assert!(
        delegate
            .description
            .contains("Do not delegate direct Desktop actions")
    );
    assert!(!delegate.description.contains('\u{2014}'));
    assert!(!delegate.description.contains('\u{2013}'));
    assert!(!protocol_emits_user_transcript("minicpm"));
    assert!(protocol_emits_user_transcript("gemini_live"));
    assert!(protocol_emits_user_transcript("openai_live"));
    assert!(protocol_emits_user_transcript("openai_realtime"));
}

#[test]
fn realtime_desktop_tool_description_removes_exec_reference_and_guides_targets() {
    let generic = maka_model::ToolDefinition {
        provider: None,
        name: "Desktop".into(),
        description: "Observe and control a host window. Frames appear automatically in exec unless observe is none.".into(),
        input_schema: serde_json::json!({"type": "object"}),
        output_schema: None,
        freeform: None,
    };
    let adapted = adapt_realtime_tool(&generic);
    assert!(!adapted.description.contains("in exec"));
    assert!(
        adapted
            .description
            .contains("Omit target only to keep operating the currently bound window")
    );
    assert!(
        adapted
            .description
            .contains("To target or switch to a window, pass an app name")
    );
    assert!(adapted.description.contains("never invent a window id"));
    assert!(!adapted.description.contains('\u{2014}'));
    assert!(!adapted.description.contains('\u{2013}'));
    assert_eq!(adapted.input_schema, generic.input_schema);
}

fn action<T: schemars::JsonSchema>(name: &str, description: &str) -> maka_model::ToolDefinition {
    maka_model::ToolDefinition {
        provider: None,
        name: name.into(),
        description: description.into(),
        input_schema: serde_json::to_value(schemars::schema_for!(T)).expect("tool schema"),
        output_schema: None,
        freeform: None,
    }
}

fn agent_mutation(
    request: &NativeRequest,
    method: &str,
    input: Value,
) -> Result<
    futures_util::future::BoxFuture<
        'static,
        maka_host_runtime::application::Result<maka_plugin_core::operation::OperationReply>,
    >,
    String,
> {
    let own = maka_host_runtime::application::ServiceTarget::Export {
        name: maka_agent_api::EXPORT.into(),
    };
    request
        .mutate_target(
            &own,
            method.into(),
            input.clone(),
            Uuid::new_v4(),
            serde_json::json!({}),
            Attachments::new(),
        )
        .or_else(|_| {
            request.mutate(
                "agent",
                0,
                method.into(),
                input,
                Uuid::new_v4(),
                serde_json::json!({}),
                Attachments::new(),
            )
        })
        .map_err(failure)
}

impl Call {
    pub async fn respond_baka_choice(
        &self,
        choice: VoiceChoice,
        request: &NativeRequest,
    ) -> Result<maka_plugin_core::operation::OperationReply, String> {
        let mut input = serde_json::to_value(&choice).map_err(failure)?;
        input["sessionId"] = Value::String(self.execution.session_id.clone());
        agent_mutation(request, "respondBakaChoice", input)?
            .await
            .map_err(failure)
    }

    fn notify(&self) {
        self.owner
            .baka
            .call_revision
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        self.owner
            .baka
            .sessions_changed(&self.execution.session_id, None);
    }

    pub fn execution(&self) -> &ExecutionIdentity {
        &self.execution
    }

    pub fn tools(&self) -> Vec<maka_agent_facts::tools::ToolDefinition> {
        self.tools
            .definitions()
            .map(adapt_realtime_tool)
            .chain(self.actions.iter().cloned())
            .collect()
    }

    async fn append(&mut self, change: Change) -> Result<(), String> {
        self.head = self
            .owner
            .durable
            .append(&self.claim, self.head, vec![change], vec![])
            .await
            .map_err(failure)?
            .head;
        Ok(())
    }

    pub async fn finalize(
        &mut self,
        id: FactId,
        occurred_at: UnixMillis,
        speech: FinalSpeech,
        action_result: bool,
    ) -> Result<Option<FactId>, String> {
        self.finalize_at(id, Some(occurred_at), speech, action_result)
            .await
    }

    async fn finalize_at(
        &mut self,
        id: FactId,
        occurred_at: Option<UnixMillis>,
        speech: FinalSpeech,
        action_result: bool,
    ) -> Result<Option<FactId>, String> {
        let pending = matches!(
            speech,
            FinalSpeech::User {
                backchannel: true,
                ..
            }
        ) && !self
            .owner
            .baka
            .open_choices(&self.execution.session_id)
            .await
            .map_err(failure)?
            .is_empty();
        let Some((speaker, text, interrupted, outbox_ref)) =
            speech.seal(pending || action_result)?
        else {
            return Ok(None);
        };
        let call_id = self.execution.run_id;
        let mut line = CallUtterance {
            call_id,
            sequence: self.head.revision + 1,
            occurred_at: occurred_at.unwrap_or_else(timestamp),
            speaker,
            text,
            interrupted,
            outbox_ref,
        };
        if let Some(old) = self
            .owner
            .durable
            .fact(call_id, id)
            .await
            .map_err(failure)?
        {
            line.sequence = old.revision;
            if occurred_at.is_none()
                && let Fact::CallUtterance(previous) = &old.fact
            {
                line.occurred_at = previous.occurred_at;
            }
            if old.fact != Fact::CallUtterance(line) {
                return Err("call_utterance_conflict".into());
            }
            return Ok(Some(id));
        }
        self.append(Change {
            id,
            at: timestamp(),
            fact: Fact::CallUtterance(line),
        })
        .await?;
        self.notify();
        Ok(Some(id))
    }

    pub async fn delegate_to_main_model(
        &self,
        request_id: &str,
        message: String,
        request: &NativeRequest,
    ) -> Result<maka_plugin_core::operation::OperationReply, String> {
        if request_id.is_empty()
            || !self
                .owner
                .is_baka_session(&self.execution.session_id)
                .await?
        {
            return Err("invalid_call_delegation".into());
        }
        let key = format!("call:{}:{request_id}", self.execution.run_id);
        let input = serde_json::json!({"sessionId":self.execution.session_id,"idempotencyKey":key,"message":message});
        agent_mutation(request, "submitMessage", input)?
            .await
            .map_err(failure)
    }

    pub async fn tool(
        &mut self,
        call_id: &str,
        name: String,
        input: Value,
    ) -> Result<(ToolSettlement, Value), String> {
        self.tool_with_cancel(call_id, name, input, self.parent.cancellation.child_token())
            .await
    }

    async fn tool_with_cancel(
        &mut self,
        call_id: &str,
        name: String,
        input: Value,
        cancel: CancellationToken,
    ) -> Result<(ToolSettlement, Value), String> {
        if call_id.is_empty() {
            return Err("empty_call_operation".into());
        }
        let run = self.execution.run_id;
        let operation_id = format!("{run}:{call_id}");
        let operation = fact_id("admit", &operation_id);
        let result = fact_id("settle", &operation_id);
        let admission = Fact::CallToolAdmitted {
            name: name.clone(),
            input_digest: hex::encode(Sha256::digest(serde_json::to_vec(&input).map_err(failure)?)),
        };
        if let Some(record) = self
            .owner
            .durable
            .fact(run, operation)
            .await
            .map_err(failure)?
        {
            if record.fact != admission {
                return Err("call_operation_conflict".into());
            }
            return match self
                .owner
                .durable
                .fact(run, result)
                .await
                .map_err(failure)?
                .map(|r| r.fact)
            {
                Some(Fact::CallToolSettled {
                    settlement, output, ..
                }) => Ok((settlement, output)),
                _ => Ok((ToolSettlement::Unknown, Value::Null)),
            };
        }
        let desktop = name == "Desktop" && self.tools.contains(&name);
        let mut temporary = None;
        let result_value = async {
            let access = if let Some((_, access)) = &self.desktop {
                access.clone()
            } else {
                let lease = temporary.insert(
                    self.owner
                        .auxiliary_lease(&self.parent, &self.execution.session_id)
                        .await
                        .map_err(|e| failure(ToolError::from(e)))?,
                );
                let access = self
                    .owner
                    .run_access(self.spec.clone(), self.claim.clone(), lease)?;
                if desktop {
                    self.tools = self
                        .owner
                        .tool_catalog
                        .bind_services(&self.tools, access.clone())?;
                    // The Computer service watches this Run between batches and retains window handles.
                    self.desktop = Some((temporary.take().unwrap(), access.clone()));
                }
                access
            };
            access.live_configuration().await.map_err(failure)?;
            let context = ToolCallContext {
                execution: self.execution.clone(),
                operation_id,
                call: ToolCallIdentity {
                    tool_call_id: call_id.into(),
                    origin: ToolOrigin::Standalone,
                },
                custody: Some(access.custody().clone()),
            };
            let prepared = self
                .tools
                .prepare(name, input, context, cancel.clone())
                .await;
            self.append(Change {
                id: operation,
                at: timestamp(),
                fact: admission,
            })
            .await?;
            let mut custody = None;
            let (settlement, output) = match prepared {
                Err(e) => (ToolSettlement::Rejected, Value::String(e.to_string())),
                Ok(effect) => {
                    let outcome = match effect.begin(self.head.revision, cancel) {
                        Ok(effect) => {
                            let (guard, work) = effect.execute();
                            custody = Some(guard);
                            work.await.and_then(|s| {
                                if desktop {
                                    s.into_code_value()
                                } else {
                                    s.into_json()
                                }
                                .map_err(ToolError::Failed)
                            })
                        }
                        Err(e) => Err(e),
                    };
                    match outcome {
                        Ok(v) => (ToolSettlement::Returned, v),
                        Err(e) => {
                            let status = match e {
                                ToolError::OutcomeUnknown(_)
                                | ToolError::OperationUnknown { .. }
                                | ToolError::OperationCleanupUnconfirmed { .. }
                                | ToolError::CleanupUnconfirmed(_) => ToolSettlement::Unknown,
                                _ => ToolSettlement::Failed,
                            };
                            (status, Value::String(e.to_string()))
                        }
                    }
                }
            };
            self.append(Change {
                id: result,
                at: timestamp(),
                fact: Fact::CallToolSettled {
                    operation,
                    settlement,
                    output: output.clone(),
                },
            })
            .await?;
            drop(custody);
            Ok((settlement, output))
        }
        .await;
        if let Some(lease) = temporary {
            lease.finish();
        }
        result_value
    }

    pub async fn close(mut self) -> Result<(), String> {
        self.append(Change::new(
            Fact::RunTerminated {
                terminal: Terminal::Completed,
                diagnostic: None,
            },
            timestamp(),
        ))
        .await?;
        self.closed = true;
        self.notify();
        Ok(())
    }
}
