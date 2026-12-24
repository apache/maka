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
    cells::{CellEvent, CellId, CellInterruption, CellOwner, CellStatus, CellView},
    external_effects::{ExternalEffectEvent, ExternalEffectKey},
    tool_call::ToolOrigin,
};
use maka_plugin_core::operation::OperationCleanup;
use std::collections::BTreeMap;

struct LostReturns {
    facts: Vec<Fact>,
    contents: Vec<ContentBlob>,
}

impl Engine {
    pub(super) async fn interrupted_host_cell(
        &self,
        view: &RunView,
        cell: &CellView,
        history: Option<&dyn HistoricalCellPort>,
    ) -> Result<Option<(Fact, ContentBlob)>, RunError> {
        if !matches!(&view.spec.backend, BackendSpec::Executor { selection, .. } if selection.executor == "external")
            || view.spec.origin != RunOrigin::Local
            || !matches!(cell.owner, CellOwner::External { run, key } if run == view.run
                && view.external.as_ref().is_some_and(|task| task.task == key.task && task.live_workspace))
            || !matches!(cell.status, CellStatus::Running)
            || cell.vm_uncertainty.is_some()
            || (cell.vm.is_some() && history.is_none())
            || !cell.notifications.is_empty()
            || !self
                .store
                .cell_started_before_host(view.run, cell.id)
                .await?
        {
            return Ok(None);
        }
        let report = match (&cell.vm, history) {
            (None, _) if cell.children.is_empty() => ContentBlob::json(&CellInterruption {
                cell: cell.id,
                diagnostic: "Host exited before releasing the external script".into(),
                children: BTreeMap::new(),
                prior_output: None,
            })?,
            (Some(_), Some(history)) if view.terminal == Some(Terminal::Failed) => {
                let Some(report) = history.observe_interruption(view, cell).await? else {
                    return Ok(None);
                };
                tokio::task::spawn_blocking(move || ContentBlob::json(&report))
                    .await
                    .map_err(|error| RunError::Internal(error.to_string()))??
            }
            _ => return Ok(None),
        };
        Ok(Some((
            Fact::Cell {
                event: CellEvent::Interrupted {
                    cell: cell.id,
                    report: report.reference().clone(),
                },
            },
            report,
        )))
    }

    async fn lost_returns(
        &self,
        view: &RunView,
        activation: &str,
        at: UnixMillis,
        history: Option<&dyn HistoricalCellPort>,
    ) -> Result<Option<LostReturns>, RunError> {
        let Some(task) = view.external.as_ref().filter(|task| {
            task.live_workspace
                && task.admitted
                && task.binding.is_some()
                && task.cleanup == OperationCleanup::Confirmed
                && task.publication.is_none()
        }) else {
            return Ok(None);
        };
        if view.spec.origin != RunOrigin::Local
            || !matches!(&view.spec.backend, BackendSpec::Executor { selection, .. } if selection.executor == "external")
        {
            return Ok(None);
        }
        let mut calls = BTreeMap::new();
        for (&operation, effect) in &task.effects {
            if !effect.unsettled() || effect.is_host_interaction() {
                continue;
            }
            if effect.returned.is_some()
                || effect.reference.is_some()
                || effect.missing_return.is_some()
            {
                return Ok(None);
            }
            let key = ExternalEffectKey {
                task: task.task,
                operation,
            };
            let call = self.store.external_effect_descriptor(view.run, key).await?;
            if !matches!(&call.origin, ToolOrigin::External { activation: original, .. } if original != activation)
            {
                return Ok(None);
            }
            let cell = match call.name.as_str() {
                "exec" => CellId::for_external(view.run, key),
                "wait" => {
                    let Some(cell) = call
                        .input
                        .get("cell_id")
                        .and_then(|v| v.as_str())
                        .and_then(|id| id.parse::<uuid::Uuid>().ok())
                        .and_then(|id| CellId::try_from(id).ok())
                    else {
                        return Ok(None);
                    };
                    cell
                }
                _ => return Ok(None),
            };
            calls.insert(operation, cell);
        }
        if !view.can_interrupt_host_calls(&calls) {
            return Ok(None);
        }
        let fenced = reconcile::interruption_fenced(view, at);
        let mut facts = Vec::new();
        let mut contents = Vec::new();
        for cell in view.cells.values() {
            match cell.status {
                CellStatus::Running => {
                    let Some((event, report)) =
                        self.interrupted_host_cell(view, cell, history).await?
                    else {
                        return Ok(None);
                    };
                    facts.push(event);
                    contents.push(report);
                }
                CellStatus::Completed {
                    accepted: false, ..
                } if !fenced || cell.has_unsettled_effects() => return Ok(None),
                _ if cell.vm_uncertainty.is_some() => return Ok(None),
                _ => {}
            }
        }
        facts.extend(
            calls
                .into_iter()
                .map(|(operation, cell)| Fact::ExternalEffect {
                    event: ExternalEffectEvent::ReturnUnavailable {
                        key: ExternalEffectKey {
                            task: task.task,
                            operation,
                        },
                        cell,
                    },
                }),
        );
        Ok(Some(LostReturns { facts, contents }))
    }

    pub async fn interrupt_lost_bridge(
        &self,
        claim: &DriverClaim,
        view: &RunView,
        activation: &str,
        at: UnixMillis,
    ) -> Result<Option<DriverExit>, RunError> {
        let Some(LostReturns {
            mut facts,
            contents,
        }) = self.lost_returns(view, activation, at, None).await?
        else {
            return Ok(None);
        };
        let terminal = if view.stopped || view.cancelled_by_risk {
            Terminal::Cancelled
        } else {
            Terminal::Failed
        };
        facts.extend(termination_facts(
            view,
            terminal.clone(),
            Some("The original tool result could not be recovered.".into()),
        ));
        if self.publish(Some(claim), view, facts, contents, at).await? {
            return Ok(Some(DriverExit::Terminal {
                run: view.run,
                terminal,
            }));
        }
        Ok(None)
    }

    pub async fn blocks_followup(
        &self,
        initial: &RunView,
        history: &dyn HistoricalCellPort,
        activation: &str,
        at: UnixMillis,
    ) -> Result<bool, RunError> {
        let mut current;
        let mut view = initial;
        while view.blocks_followup() {
            if view.terminal.is_none() {
                return Ok(true);
            }
            let Some(LostReturns { facts, contents }) = self
                .lost_returns(view, activation, at, Some(history))
                .await?
            else {
                return Ok(true);
            };
            let publication = PendingPublication {
                run: view.run,
                claim: None,
                head: Head::from(view),
                changes: facts
                    .into_iter()
                    .map(|fact| Change::new(fact, at))
                    .collect(),
                contents,
                steering: None,
                resubmission: Arc::default(),
            };
            match self
                .store
                .observe_at_head(
                    view.run,
                    publication.head,
                    publication.changes.clone(),
                    publication.contents.clone(),
                )
                .await
            {
                Ok(_) => {}
                Err(error) => match error.underlying() {
                    StoreError::RevisionConflict { .. } => {}
                    StoreError::CommitUnknown(_) | StoreError::OperationUnknown => {
                        let read = self
                            .store
                            .publication(view.run, publication.fact_ids().collect(), None)
                            .await?;
                        if !publication.original_recorded(&read.facts)?
                            && read.head == publication.head
                        {
                            return Err(error.into());
                        }
                    }
                    _ => return Err(error.into()),
                },
            }
            current = self.store.frontier(initial.run).await?;
            view = &current;
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::future::BoxFuture;
    use maka_agent_facts::{
        cells::{CellEvent, CellInterruption, CellOwner, CellStatus, CellView},
        durable::{
            BackendSpec, BlockerId, BlockerKind, Budget, ExecutionIdentity, ExternalTaskId, RunId,
            RunOrigin, RunOwner, RunSpec, SCHEMA_VERSION, Terminal, ToolDisplay, Trigger,
            UnixMillis,
        },
        execution::CollaborationMode,
        external_effects::{
            ExternalEffectDescriptor, ExternalEffectEvent, ExternalEffectKey,
            StoredExternalEffectDescriptor,
        },
        input::{DeliveredMessage, MessageInput, RunInput},
        language::Language,
        message::{MessageDisposition, Placement, RootSourceMessage},
        tool_call::ToolOrigin,
        tools::ToolDefinition,
    };
    use maka_agent_state::{
        Admission, Change, ContentBlob, DriverDomain, SessionQuiescence, Store,
    };
    use maka_event_log::{
        ROOT_MIGRATIONS,
        root::{RootNamespaces, RootOwner},
        root_store::RootStore,
    };
    use maka_plugin_core::operation::{OperationCleanup, RecoveryRef};
    use serde_json::json;
    use std::sync::Arc;
    use uuid::Uuid;

    struct GoneVmPort;

    impl HistoricalCellPort for GoneVmPort {
        fn observe_interruption<'a>(
            &'a self,
            _view: &'a RunView,
            cell: &'a CellView,
        ) -> BoxFuture<'a, Result<Option<CellInterruption>, RunError>> {
            let id = cell.id;
            let children = cell.children.clone();
            Box::pin(async move {
                Ok(Some(CellInterruption {
                    cell: id,
                    diagnostic: "Original VM process is confirmed gone".into(),
                    children,
                    prior_output: None,
                }))
            })
        }
    }

    #[derive(Clone, Copy)]
    enum PeerKind {
        BoundQuestion,
        UnboundQuestion,
        UnboundShell,
    }

    #[tokio::test]
    async fn lost_returns_recovers_exec_alongside_abandoned_host_interactions() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root_owner = Arc::new(
            RootOwner::create(
                &temp.path().join("root"),
                &RootNamespaces {
                    ownership: temp.path().join("ownership"),
                    control: temp.path().join("control"),
                },
            )
            .expect("create root"),
        );
        let mut migrations = ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        let root = RootStore::open(root_owner, &migrations)
            .await
            .expect("open root");
        let data = root.data_writer().expect("data writer");
        let store = Store::new(
            data.clone(),
            DriverDomain::new(data.clone()).expect("driver domain"),
        )
        .expect("store");
        let owner: RunOwner = serde_json::from_value(
            json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
        )
        .expect("owner");
        let empty = ContentBlob::json(&json!({})).expect("empty");
        let old_activation = Uuid::new_v4().to_string();
        let new_activation = Uuid::new_v4().to_string();

        let make_effect = |session: &str,
                           turn_id: &str,
                           run: RunId,
                           task: ExternalTaskId,
                           op: Uuid,
                           name: &str| {
            let key = ExternalEffectKey {
                task,
                operation: op,
            };
            let def = ToolDefinition {
                name: name.into(),
                description: name.into(),
                input_schema: json!({"type": "object"}),
                output_schema: None,
                provider: None,
                freeform: None,
            };
            let def_blob = ContentBlob::json(&def).expect("def blob");
            let descriptor = ExternalEffectDescriptor {
                schema_version: SCHEMA_VERSION,
                protocol: "maka.external-host-effect".into(),
                execution: ExecutionIdentity {
                    session_id: session.into(),
                    turn_id: turn_id.into(),
                    run_id: run,
                },
                key,
                origin: ToolOrigin::External {
                    task,
                    operation: op,
                    package_id: "maka.agent.agent".into(),
                    entry_id: "external".into(),
                    activation: old_activation.clone(),
                },
                operation_id: format!("external:{task}:{op}"),
                name: def.name.clone(),
                input: json!({}),
                definition: def,
                catalog_digest: empty.reference().digest.clone(),
                resources: vec![],
            };
            let stored = StoredExternalEffectDescriptor::with_definition_ref(
                &descriptor,
                def_blob.reference().clone(),
            );
            let desc_blob = ContentBlob::json(&stored).expect("desc blob");
            (key, def_blob, desc_blob)
        };

        for (idx, (session, peer_kind, expect_unblocked)) in [
            ("s_mixed_bound_question", PeerKind::BoundQuestion, true),
            ("s_mixed_unbound_question", PeerKind::UnboundQuestion, true),
            ("s_mixed_unbound_shell", PeerKind::UnboundShell, false),
        ]
        .into_iter()
        .enumerate()
        {
            let base = 1_700_000_000_000i64 + (idx as i64) * 10_000;
            let input_text = MessageInput::from(format!("mixed {session}"));
            let msg = RootSourceMessage {
                message: DeliveredMessage {
                    message_id: format!("m-{}", Uuid::new_v4()),
                    submitted_content_digest: input_text.content_digest().expect("digest"),
                    content: input_text.clone(),
                    origin: None,
                },
                unprepared_content: input_text,
                submitted_placement: Placement::CurrentTurn,
                disposition: MessageDisposition::Steering,
                submitted_intent: None,
                from_channel: false,
            };
            let input_blob = ContentBlob::json(&RunInput::Message {
                content: msg.message.content.clone(),
                request_fingerprint: None,
                source_messages: vec![msg],
            })
            .expect("input");
            let turn_id = Uuid::new_v4().to_string();
            let spec = RunSpec {
                schema_version: SCHEMA_VERSION,
                session_id: session.into(),
                owner: owner.clone(),
                turn_id: turn_id.clone(),
                origin: RunOrigin::Local,
                trigger: Trigger::Message {
                    message_id: format!("m-{}", Uuid::new_v4()),
                },
                workspace: "/tmp".into(),
                permission_basis: maka_sandbox::workspace::PermissionBasis {
                    boundary_revision: 1,
                    binding: maka_sandbox::workspace::BindingStamp {
                        id: Uuid::new_v4(),
                        permission_epoch: 1,
                    },
                },
                permission_ceiling: maka_sandbox::Permissions {
                    sandbox: maka_sandbox::Sandbox::Disabled,
                    approval: maka_sandbox::Approval::Never,
                },
                host_capabilities: Default::default(),
                network_approval_ceiling: None,
                filesystem_approval_ceiling: None,
                backend: serde_json::from_value::<BackendSpec>(json!({
                    "kind": "executor",
                    "selection": {
                        "executor": "external",
                        "settings": { "runtime": "antigravity" }
                    },
                    "descriptor": empty.reference()
                }))
                .expect("backend"),
                collaboration: CollaborationMode::Agent,
                language: Language::EN,
                tool_discovery: false,
                allowed_tools: None,
                mcp_revision: None,
                compaction_prompt: None,
                memory_projection: None,
                memory_admission: Default::default(),
                automatic_memory_epoch: None,
                system_prompt: empty.reference().clone(),
                tool_selection: empty.reference().clone(),
                input: input_blob.reference().clone(),
                budget: Budget {
                    tokens: None,
                    retries: 2,
                    deadline: None,
                },
                budget_basis: Default::default(),
            };
            let run = RunId::new();
            let head = store
                .admit(Admission::with_identity(
                    run,
                    spec,
                    UnixMillis(base),
                    vec![empty.clone(), input_blob],
                ))
                .await
                .expect("admit")
                .head;
            let claim = store.claim(run).await.expect("claim");
            let task = ExternalTaskId::new();
            let task_desc = ContentBlob::json(&json!({
                "protocol": "maka.native-executor-task",
                "source": {
                    "executor_id": "external",
                    "package_id": "maka.agent.agent",
                    "entry_id": "external",
                    "activation": old_activation.clone()
                },
                "payload": {}
            }))
            .expect("task desc");
            let exec_op = Uuid::new_v4();
            let peer_op = Uuid::new_v4();
            let (exec_key, exec_def, exec_desc) =
                make_effect(session, &turn_id, run, task, exec_op, "exec");
            let peer_name = match peer_kind {
                PeerKind::BoundQuestion | PeerKind::UnboundQuestion => "AskUserQuestion",
                PeerKind::UnboundShell => "Shell",
            };
            let (peer_key, peer_def, peer_desc) =
                make_effect(session, &turn_id, run, task, peer_op, peer_name);
            let cell = CellId::for_external(run, exec_key);
            let cell_src =
                ContentBlob::json(&json!({"code": "await tools.Read({})"})).expect("src");
            let stamp = |off| UnixMillis(base + off);

            let head = store
                .append(
                    &claim,
                    head,
                    vec![
                        Change::new(
                            Fact::ExternalTaskPrepared {
                                task,
                                descriptor: task_desc.reference().clone(),
                                live_workspace: true,
                            },
                            stamp(10),
                        ),
                        Change::new(Fact::ExternalTaskAdmitted { task }, stamp(20)),
                        Change::new(
                            Fact::ExternalTaskBound {
                                task,
                                descriptor: task_desc.reference().clone(),
                            },
                            stamp(25),
                        ),
                    ],
                    vec![task_desc],
                )
                .await
                .expect("task")
                .head;

            let mut changes = vec![
                Change::new(
                    Fact::ExternalEffect {
                        event: ExternalEffectEvent::Prepared {
                            key: exec_key,
                            descriptor: exec_desc.reference().clone(),
                        },
                    },
                    stamp(30),
                ),
                Change::new(
                    Fact::ExternalEffect {
                        event: ExternalEffectEvent::Admitted {
                            key: exec_key,
                            approval: None,
                        },
                    },
                    stamp(35),
                ),
                Change {
                    id: cell.started_fact_id(),
                    at: stamp(40),
                    fact: Fact::Cell {
                        event: CellEvent::Started {
                            cell,
                            owner: CellOwner::External { run, key: exec_key },
                            source: cell_src.reference().clone(),
                        },
                    },
                },
                Change::new(
                    Fact::ExternalEffect {
                        event: ExternalEffectEvent::Prepared {
                            key: peer_key,
                            descriptor: peer_desc.reference().clone(),
                        },
                    },
                    stamp(42),
                ),
            ];
            if matches!(
                peer_kind,
                PeerKind::BoundQuestion | PeerKind::UnboundQuestion
            ) {
                changes.push(Change::new(
                    Fact::ExternalEffect {
                        event: ExternalEffectEvent::DisplayRecorded {
                            key: peer_key,
                            display: ToolDisplay {
                                title: None,
                                presentation: Some("maka.interactions.Questions@1/ask".into()),
                            },
                        },
                    },
                    stamp(43),
                ));
            }
            changes.push(Change::new(
                Fact::ExternalEffect {
                    event: ExternalEffectEvent::Admitted {
                        key: peer_key,
                        approval: None,
                    },
                },
                stamp(45),
            ));
            if matches!(peer_kind, PeerKind::BoundQuestion) {
                let digest = format!("sha256-{}", "c".repeat(64));
                let question_ref: RecoveryRef = serde_json::from_value(json!({
                    "source": {"stateDomain": "c".repeat(64), "deployment": Uuid::new_v4(), "revision": 1},
                    "namespace": [Uuid::new_v4()],
                    "export": "questions",
                    "method": "ask",
                    "operation": Uuid::new_v4(),
                    "fingerprint": digest,
                    "recovery": "journal_v1",
                    "contract": {"name": "maka.interactions.Questions", "version": 1, "transport": "remote", "digest": digest}
                }))
                .expect("question ref");
                changes.push(Change::new(
                    Fact::ExternalEffect {
                        event: ExternalEffectEvent::Bound {
                            key: peer_key,
                            reference: question_ref,
                        },
                    },
                    stamp(47),
                ));
            }
            changes.extend([
                Change::new(
                    Fact::ExternalTaskCleanupObserved {
                        task,
                        cleanup: OperationCleanup::Confirmed,
                    },
                    stamp(50),
                ),
                Change::new(
                    Fact::Blocked {
                        blocker: BlockerId::new(),
                        reason: BlockerKind::ExternalEffectUnknown {
                            task,
                            operation: exec_op,
                        },
                    },
                    stamp(55),
                ),
                Change::new(
                    Fact::Blocked {
                        blocker: BlockerId::new(),
                        reason: BlockerKind::ExternalEffectUnknown {
                            task,
                            operation: peer_op,
                        },
                    },
                    stamp(56),
                ),
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Failed,
                        diagnostic: Some("lost bridge with mixed calls".into()),
                    },
                    stamp(60),
                ),
            ]);
            store
                .append(
                    &claim,
                    head,
                    changes,
                    vec![exec_def, exec_desc, peer_def, peer_desc, cell_src],
                )
                .await
                .expect("append");

            // Reopen a fresh DriverDomain to simulate a restarted Host observing a prior crash.
            let restarted = Store::new(
                data.clone(),
                DriverDomain::new(data.clone()).expect("restarted domain"),
            )
            .expect("restarted store");
            restarted.capture_host_start().await.expect("host start");
            let engine = Engine::new(restarted);
            let before = store.frontier(run).await.expect("before");
            assert!(before.blocks_followup(), "{session} must start blocked");
            let still_blocked = engine
                .blocks_followup(&before, &GoneVmPort, &new_activation, stamp(100))
                .await
                .expect("blocks_followup");
            assert_eq!(still_blocked, !expect_unblocked, "{session}");

            let after = store.frontier(run).await.expect("after");
            let ext = after.external.as_ref().expect("external");
            if expect_unblocked {
                assert_eq!(
                    ext.effects[&exec_op].missing_return,
                    Some(cell),
                    "{session}"
                );
                assert_eq!(ext.effects[&peer_op].missing_return, None, "{session}");
                let stored_cell = store
                    .cells()
                    .read(session, cell)
                    .await
                    .expect("read cell")
                    .expect("cell");
                assert!(
                    matches!(stored_cell.status, CellStatus::Interrupted { .. }),
                    "{session}"
                );
                assert!(after.settled_interrupted_host_calls(), "{session}");
                assert_eq!(
                    store
                        .session_quiescence(owner.clone(), session.into())
                        .await
                        .expect("quiescence"),
                    SessionQuiescence::Quiescent,
                    "{session}"
                );
            } else {
                assert_eq!(ext.effects[&exec_op].missing_return, None, "{session}");
                assert_eq!(ext.effects[&peer_op].missing_return, None, "{session}");
            }
        }
    }
}
