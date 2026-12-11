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

use maka_agent_facts::{
    accounting::ModelEvidence,
    composition::{CompositionSurface, RequestComposition},
    configuration::policy::StorageLifecyclePolicy,
    context::ModelPurpose,
    durable::{
        BackendSpec, Budget, ContentRef, Fact, RequestSpec, RunId, RunOrigin, RunOwner, RunSpec,
        SCHEMA_VERSION, StepId, Terminal, Trigger, UnixMillis,
    },
    execution::{CollaborationMode, ModelBinding},
    input::{DeliveredMessage, MessageInput, RunInput},
    language::Language,
    message::{MessageDisposition, Placement, RootSourceMessage},
};
use maka_agent_state::{
    Admission, Change, ContentBlob, DriverClaim, DriverDomain, Head, Store,
    cold_archive::{apply_storage_lifecycle, is_archived_sync},
    session_history::SessionHistory,
};
use maka_event_log::{
    RootStore,
    connection::Query,
    root::{RootNamespaces, RootOwner},
};
use rusqlite::Connection;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

const MS_PER_DAY: u64 = 86_400_000;

struct Fixture {
    _temp: tempfile::TempDir,
    root: Arc<RootStore>,
    store: Store,
    owner: RunOwner,
    empty: ContentBlob,
}

impl Fixture {
    async fn open() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let root_owner = RootOwner::create(
            &base.join("root"),
            &RootNamespaces {
                ownership: base.join("owners"),
                control: base.join("control"),
            },
        )
        .unwrap();
        let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(maka_agent_state::MIGRATIONS)
            .copied()
            .collect();
        let root = Arc::new(
            RootStore::open(Arc::new(root_owner), &catalog)
                .await
                .unwrap(),
        );
        let data = root.data_writer().unwrap();
        let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
        let owner: RunOwner = serde_json::from_value(
            json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
        )
        .unwrap();
        Self {
            _temp: temp,
            root,
            store,
            owner,
            empty: ContentBlob::json(&json!({})).unwrap(),
        }
    }

    fn spec(&self, session: &str, input: ContentRef) -> RunSpec {
        let blob = self.empty.reference().clone();
        RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: session.into(),
            owner: self.owner.clone(),
            turn_id: Uuid::new_v4().to_string(),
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
            network_approval_ceiling: None,
            filesystem_approval_ceiling: None,
            backend: BackendSpec::Model {
                binding: binding(),
                descriptor: blob.clone(),
            },
            collaboration: CollaborationMode::Agent,
            language: Language::EN,
            tool_discovery: false,
            allowed_tools: None,
            mcp_revision: None,
            compaction_prompt: None,
            memory_projection: None,
            memory_admission: Default::default(),
            automatic_memory_epoch: None,
            system_prompt: blob.clone(),
            tool_selection: blob,
            input,
            budget: Budget {
                tokens: None,
                retries: 2,
                deadline: None,
            },
            budget_basis: None,
        }
    }

    async fn admit_at(&self, session: &str, at_ms: u64) -> (RunId, Head, DriverClaim) {
        let input_text = MessageInput::from(format!("hello-{session}-{at_ms}"));
        let msg = RootSourceMessage {
            message: DeliveredMessage {
                message_id: format!("m-{}", Uuid::new_v4()),
                submitted_content_digest: input_text.content_digest().unwrap(),
                content: input_text.clone(),
                origin: None,
            },
            unprepared_content: input_text,
            submitted_placement: Placement::CurrentTurn,
            disposition: MessageDisposition::Steering,
            submitted_intent: None,
            from_channel: false,
        };
        let input = ContentBlob::json(&RunInput::Message {
            content: msg.message.content.clone(),
            request_fingerprint: None,
            source_messages: vec![msg],
        })
        .unwrap();
        let spec = self.spec(session, input.reference().clone());
        let run = RunId::new();
        let head = self
            .store
            .admit(Admission::with_identity(
                run,
                spec,
                UnixMillis(at_ms as i64),
                vec![input, self.empty.clone()],
            ))
            .await
            .unwrap()
            .head;
        let claim = self.store.claim(run).await.unwrap();
        (run, head, claim)
    }
}

fn binding() -> ModelBinding {
    ModelBinding {
        connection_id: "conn-1".into(),
        connection_slug: "fixture".into(),
        model: "fixture".into(),
    }
}

#[tokio::test]
async fn offline_model_disposition_reopens_local_goal_admission_without_cleanup_proof() {
    use maka_agent_facts::durable::{
        BlockerKind, ExecutionIdentity, LocalProcessTarget, ModelAttemptId,
    };
    use maka_plugin_core::operation::OperationCleanup;

    let fx = Fixture::open().await;
    let session = "sess-offline-disposition";
    let (run, head, claim) = fx.admit_at(session, 100).await;
    let view = fx.store.frontier(run).await.unwrap();
    let step = StepId::new();
    let attempt = ModelAttemptId::new();
    let target = LocalProcessTarget::ModelReader { attempt };
    let surface = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let request = ContentBlob::json(&step_spec(
        step,
        surface.reference().clone(),
        fx.empty.reference().clone(),
    ))
    .unwrap();
    let process = json!({"pid": 11, "instance": {"platform": "windows", "boot_identifier": [1,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0], "creation_time": 42}});
    let head = fx.store.append(
        &claim,
        head,
        vec![
            Change::new(Fact::StepPrepared { step, request: request.reference().clone(), adjudications: vec![] }, UnixMillis(102)),
            Change::new(Fact::ModelAttemptPrepared { step, attempt }, UnixMillis(103)),
            Change::new(Fact::ModelAttemptAdmitted {
                attempt,
                upstream: json!({"nativeReader": {
                    "version": 1, "owner": fx.owner, "step": step, "attempt": attempt,
                    "execution": ExecutionIdentity { run_id: run, session_id: session.into(), turn_id: view.spec.turn_id },
                    "process": process,
                }}),
            }, UnixMillis(104)),
            Change::new(Fact::Blocked {
                blocker: maka_agent_facts::durable::BlockerId::new(),
                reason: BlockerKind::ModelCleanupUnconfirmed { attempt, diagnostic: "legacy reader".into() },
            }, UnixMillis(105)),
        ],
        vec![surface, request],
    ).await.unwrap().head;
    let validate = |_: Option<&maka_agent_facts::cells::CellVmBinding>,
                    identity: &serde_json::Value| {
        identity
            .pointer("/instance/creation_time")
            .and_then(serde_json::Value::as_u64)
            == Some(42)
    };
    assert!(
        fx.store
            .dispose_local_process(
                &fx.root,
                session.into(),
                run,
                target,
                UnixMillis(106),
                validate
            )
            .await
            .is_err()
    );
    assert!(
        !fx.store
            .session_tree_admits_run(fx.owner.clone(), session.into(), "sess-".into())
            .await
            .unwrap()
    );

    drop(claim);
    let Fixture {
        _temp,
        root,
        store,
        owner,
        ..
    } = fx;
    drop(store);
    Arc::try_unwrap(root).ok().unwrap().close().await.unwrap();
    let path = _temp.path().join("root");
    let ns = RootNamespaces {
        ownership: _temp.path().join("owners"),
        control: _temp.path().join("control"),
    };
    let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    let lease = RootOwner::open_existing(&path, &ns).unwrap();
    assert_eq!(
        RootOwner::open_existing(&path, &ns).err().unwrap().kind(),
        std::io::ErrorKind::WouldBlock
    );
    let offline = RootStore::open_for_offline_maintenance(Arc::new(lease), &catalog)
        .await
        .unwrap();
    let data = offline.data_writer().unwrap();
    let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
    let wrong = LocalProcessTarget::ModelReader {
        attempt: ModelAttemptId::new(),
    };
    for (session, target) in [("wrong-session", target), (session, wrong)] {
        assert!(
            store
                .dispose_local_process(
                    &offline,
                    session.into(),
                    run,
                    target,
                    UnixMillis(106),
                    validate
                )
                .await
                .is_err()
        );
        assert_eq!(Head::from(&store.frontier(run).await.unwrap()), head);
    }
    assert!(
        store
            .dispose_local_process(
                &offline,
                session.into(),
                run,
                target,
                UnixMillis(106),
                validate
            )
            .await
            .unwrap()
    );
    let after = Head::from(&store.frontier(run).await.unwrap());
    assert!(
        !store
            .dispose_local_process(
                &offline,
                session.into(),
                run,
                target,
                UnixMillis(107),
                validate
            )
            .await
            .unwrap()
    );
    assert_eq!(Head::from(&store.frontier(run).await.unwrap()), after);
    drop(store);
    offline.close().await.unwrap();

    let reopened = RootStore::open(Arc::new(RootOwner::open(&path, &ns).unwrap()), &catalog)
        .await
        .unwrap();
    let data = reopened.data_writer().unwrap();
    let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
    let original = store.frontier(run).await.unwrap();
    assert_eq!(original.terminal, Some(Terminal::Failed));
    assert_eq!(
        original.attempts[&attempt].cleanup,
        OperationCleanup::Unconfirmed
    );
    assert!(original.attempts[&attempt].closed.is_none());
    assert!(original.has_unsettled_recovery());
    assert!(!original.blocks_followup());
    assert!(
        store
            .session_tree_admits_run(owner.clone(), session.into(), "sess-".into())
            .await
            .unwrap()
    );
    assert!(
        !store
            .session_quiescence(owner.clone(), session.into())
            .await
            .unwrap()
            .is_quiescent()
    );
    let goal_id = Uuid::new_v4();
    let message_id = "m-goal-after-offline-disposition";
    let prompt: MessageInput = "advance the goal after the old run".to_owned().into();
    let source = RootSourceMessage {
        message: DeliveredMessage {
            message_id: message_id.into(),
            submitted_content_digest: prompt.content_digest().unwrap(),
            content: prompt.clone(),
            origin: Some(maka_agent_facts::message::MessageOrigin::Goal {
                goal_id: goal_id.to_string(),
                objective: "advance the goal".into(),
            }),
        },
        unprepared_content: prompt.clone(),
        submitted_placement: Placement::NextTurn,
        disposition: MessageDisposition::Followup,
        submitted_intent: None,
        from_channel: false,
    };
    let source_blob = ContentBlob::json(&source).unwrap();
    let input = ContentBlob::json(&RunInput::Message {
        content: prompt,
        request_fingerprint: None,
        source_messages: vec![source],
    })
    .unwrap();
    let mut spec = original.spec;
    spec.trigger = Trigger::Goal { goal_id };
    spec.turn_id = Uuid::new_v4().to_string();
    spec.input = input.reference().clone();
    spec.budget_basis = Some(input.reference().clone());
    use maka_agent_state::queue::{
        Consume, MessageResolution, PreparedRequest, QueueCommand, QueueEdit, RequestId,
    };
    let queue = store.queue();
    let queued = RequestId(message_id.into());
    let revision = queue.revision(session.into()).await.unwrap();
    queue
        .execute(
            session.into(),
            QueueCommand {
                id: maka_agent_facts::durable::FactId::new(),
                at: UnixMillis(108),
                expected_revision: revision,
                edit: QueueEdit::Enqueue {
                    placement: maka_agent_state::queue::Placement::Followup,
                    request: Box::new(PreparedRequest {
                        id: queued.clone(),
                        message_id: message_id.into(),
                        enqueue_memory_epoch: None,
                        source: source_blob.reference().clone(),
                        resources: input.reference().clone(),
                        spec: spec.clone(),
                        required_tools: Default::default(),
                    }),
                },
            },
            vec![source_blob, input],
        )
        .await
        .unwrap();
    let (expected_revision, entry) = queue
        .admittable_followup(owner, session.into(), "sess-".into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(entry.request.id, queued);
    struct GoalBasis(ContentRef);
    impl maka_agent_state::AdmissionGuard for GoalBasis {
        fn validate(
            &self,
            _: &Connection,
            _: RunId,
            spec: &RunSpec,
        ) -> Result<(), maka_event_log::StoreError> {
            if spec.budget_basis.as_ref() != Some(&self.0) {
                return Err(maka_event_log::StoreError::InvalidTransition(
                    "Goal admission lost its budget basis".into(),
                ));
            }
            Ok(())
        }
    }
    let basis = Arc::new(GoalBasis(spec.budget_basis.clone().unwrap()));
    let admission = Admission::new(spec, UnixMillis(109), vec![])
        .with_guard(basis)
        .with_goal_completion_owner("sess-".into())
        .with_queue(Consume {
            session: session.into(),
            requests: vec![queued],
            expected_revision,
        });
    let successor = admission.run();
    store.admit(admission).await.unwrap();
    assert_eq!(
        queue
            .resolve_message(session.into(), message_id.into())
            .await
            .unwrap(),
        MessageResolution::Delivered {
            run: successor,
            shared: false
        }
    );
    drop(store);
    reopened.close().await.unwrap();
}

#[tokio::test]
async fn offline_cell_disposition_preserves_unknown_child_effects() {
    use maka_agent_facts::{
        cells::{CellEvent, CellOwner, CellVmBinding},
        durable::{
            AgentStepLink, LocalProcessTarget, ModelAttemptId, ToolDecision, ToolDisplay, ToolKey,
        },
        model::{ModelPart, ModelToolCall, ModelUsage, ToolInput},
        tools::ToolSemantics,
    };
    use maka_plugin_core::operation::OperationCleanup;

    let fx = Fixture::open().await;
    let mut cases = Vec::new();
    for (session, unresolved) in [("sess-no-child", false), ("sess-unknown-child", true)] {
        let (run, head, claim) = fx.admit_at(session, 100).await;
        let step = StepId::new();
        let attempt = ModelAttemptId::new();
        let tool = ToolKey {
            attempt,
            call: "code".into(),
        };
        let owner = CellOwner::Agent {
            link: AgentStepLink { run, step, attempt },
            call: tool.call.clone(),
        };
        let cell = owner.cell_id().unwrap();
        let surface = ContentBlob::json(&CompositionSurface {
            system_prompt: None,
            tools: Vec::new(),
            sources: Vec::new(),
        })
        .unwrap();
        let input = fx.empty.reference().clone();
        let request =
            ContentBlob::json(&step_spec(step, surface.reference().clone(), input.clone()))
                .unwrap();
        let vm = CellVmBinding {
            runtime: "maka.javascript.v8-host".into(),
            version: 1,
            descriptor: input.clone(),
        };
        let change = |fact| Change::new(fact, UnixMillis(105));
        let event = |event| change(Fact::Cell { event });
        let mut changes = vec![
            change(Fact::StepPrepared {
                step,
                request: request.reference().clone(),
                adjudications: vec![],
            }),
            change(Fact::ModelAttemptPrepared { attempt, step }),
            change(Fact::ModelAttemptAdmitted {
                attempt,
                upstream: json!({}),
            }),
            change(Fact::ModelObserved {
                attempt,
                index: 0,
                continuation: None,
                part: ModelPart::ToolCall {
                    call: ModelToolCall {
                        id: tool.call.clone(),
                        name: "exec".into(),
                        input: ToolInput::Json(json!({})),
                        provider_options: None,
                        provider_executed: false,
                    },
                },
            }),
            change(Fact::ModelClosed {
                attempt,
                outcome: maka_agent_facts::accounting::Outcome::Success,
                diagnostic: None,
                usage: ModelUsage::default(),
                protocol: json!({}),
            }),
            change(Fact::ModelCleanupObserved {
                attempt,
                cleanup: OperationCleanup::Confirmed,
            }),
            change(Fact::ToolDecided {
                tool: tool.clone(),
                decision: ToolDecision::Approved {
                    input: input.clone(),
                    resources: vec![],
                    approval: None,
                    display: ToolDisplay {
                        title: None,
                        presentation: None,
                    },
                    semantics: ToolSemantics::Parallel,
                },
            }),
            change(Fact::ToolAdmitted { tool }),
            Change {
                id: cell.started_fact_id(),
                at: UnixMillis(105),
                fact: Fact::Cell {
                    event: CellEvent::Started {
                        cell,
                        owner,
                        source: input.clone(),
                    },
                },
            },
            event(CellEvent::VmBound {
                cell,
                binding: vm.clone(),
            }),
        ];
        let operation = Uuid::new_v4();
        if unresolved {
            changes.extend([
                event(CellEvent::ChildPrepared {
                    cell,
                    operation,
                    name: "external".into(),
                    semantics: ToolSemantics::Parallel,
                    input,
                    resources: vec![],
                }),
                event(CellEvent::ChildAdmitted { cell, operation }),
            ]);
        }
        let head = fx
            .store
            .append(&claim, head, changes, vec![surface, request])
            .await
            .unwrap()
            .head;
        fx.store
            .observe_at_head(
                run,
                head,
                vec![event(CellEvent::VmCleanupUnconfirmed {
                    cell,
                    binding: Some(vm),
                    diagnostic: "legacy VM".into(),
                })],
                vec![],
            )
            .await
            .unwrap();
        cases.push((session, run, cell, unresolved.then_some(operation)));
    }

    let Fixture {
        _temp,
        root,
        store,
        owner,
        ..
    } = fx;
    drop(store);
    Arc::try_unwrap(root).ok().unwrap().close().await.unwrap();
    let path = _temp.path().join("root");
    let ns = RootNamespaces {
        ownership: _temp.path().join("owners"),
        control: _temp.path().join("control"),
    };
    let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    let offline = RootStore::open_for_offline_maintenance(
        Arc::new(RootOwner::open_existing(&path, &ns).unwrap()),
        &catalog,
    )
    .await
    .unwrap();
    let data = offline.data_writer().unwrap();
    let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
    for &(session, run, cell, _) in &cases {
        assert!(
            store
                .dispose_local_process(
                    &offline,
                    session.into(),
                    run,
                    LocalProcessTarget::CellVm { cell },
                    UnixMillis(106),
                    |binding, _| binding.is_some()
                )
                .await
                .unwrap()
        );
    }
    drop(store);
    offline.close().await.unwrap();
    let root = RootStore::open(Arc::new(RootOwner::open(&path, &ns).unwrap()), &catalog)
        .await
        .unwrap();
    let data = root.data_writer().unwrap();
    let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
    for (session, run, cell, unknown) in cases {
        let old = store.frontier(run).await.unwrap();
        assert_eq!(old.terminal, Some(Terminal::Failed));
        let vm = &old.cells[&cell];
        assert_eq!(vm.vm_uncertainty.as_deref(), Some("legacy VM"));
        assert!(!vm.physical_cleanup_confirmed());
        if let Some(child) = unknown {
            assert!(!vm.children[&child].known());
            assert!(vm.children[&child].reply.is_none());
        }
        assert_eq!(old.blocks_followup(), unknown.is_some());
        assert_eq!(
            store
                .session_tree_admits_run(owner.clone(), session.into(), "sess-".into())
                .await
                .unwrap(),
            unknown.is_none()
        );
    }
    drop(store);
    root.close().await.unwrap();
}

fn step_spec(step: StepId, surface: ContentRef, blob: ContentRef) -> RequestSpec {
    RequestSpec {
        schema_version: SCHEMA_VERSION,
        step,
        composition: RequestComposition {
            surface,
            dynamic_context: Vec::new(),
            tool_catalog_digest: blob.digest.clone(),
            provider_options: None,
            max_output_tokens: None,
        },
        summary_repair_of: None,
        compaction_recovery: None,
        source_capture: blob.clone(),
        source_digest: blob.digest.clone(),
        effective_source_digest: blob.digest.clone(),
        provenance: blob.clone(),
        tool_contracts: None,
        projection: None,
        adjudications: Vec::new(),
        steering: Vec::new(),
        request: blob.clone(),
        protocol: "maka.agent.native.model/v1".into(),
        protocol_version: 1,
        recovery_contract: blob.clone(),
        request_contents: vec![blob],
        accounting: ModelEvidence {
            binding: binding(),
            model_id: "fixture".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    }
}

struct SessionTableCounts(String, String);
impl Query for SessionTableCounts {
    type Output = (i64, i64, bool, i64);
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        let facts: i64 = c.query_row(
            "SELECT COUNT(*) FROM agent_facts f JOIN agent_run_specs s ON s.run=f.run WHERE s.owner=?1 AND s.session=?2",
            rusqlite::params![self.0, self.1],
            |r| r.get(0),
        )?;
        let hist: i64 = c.query_row(
            "SELECT COUNT(*) FROM agent_session_history h JOIN agent_namespaces ns ON ns.id=h.namespace_id WHERE ns.owner=?1 AND ns.session=?2",
            rusqlite::params![self.0, self.1],
            |r| r.get(0),
        )?;
        let archived = is_archived_sync(c, &self.0, &self.1)?;
        let pruned: i64 = c.query_row(
            "SELECT COALESCE(MAX(recall_slimmed), 0) FROM agent_session_archives WHERE owner=?1 AND session=?2",
            rusqlite::params![self.0, self.1],
            |r| r.get(0),
        )?;
        Ok((facts, hist, archived, pruned))
    }
}

#[tokio::test]
async fn tier1_lossless_freeze_auto_thaw_and_live_continuation() {
    let fx = Fixture::open().await;
    let session = "sess-cold-tier1";
    let t0 = 1_700_000_000_000u64;
    let (_run, head, claim) = fx.admit_at(session, t0).await;

    let surface = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let step = StepId::new();
    let req = ContentBlob::json(&step_spec(
        step,
        surface.reference().clone(),
        fx.empty.reference().clone(),
    ))
    .unwrap();
    let head = fx
        .store
        .append(
            &claim,
            head,
            vec![
                Change::new(
                    Fact::StepPrepared {
                        step,
                        request: req.reference().clone(),
                        adjudications: Vec::new(),
                    },
                    UnixMillis((t0 + 10) as i64),
                ),
                Change::new(
                    Fact::BudgetCharged { tokens: 123 },
                    UnixMillis((t0 + 20) as i64),
                ),
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis((t0 + 30) as i64),
                ),
            ],
            vec![surface, req],
        )
        .await
        .unwrap()
        .head;
    assert_eq!(head.revision, 4);

    let data = fx.root.data_writer().unwrap();
    let history = SessionHistory::new(data.clone(), fx.owner.clone(), session.into());
    let cut_before = history.capture().await.unwrap();
    let page_before = history.page(&cut_before, 0, 100).await.unwrap();
    assert_eq!(page_before.items.len(), 4);

    let now_ms = t0 + 20 * MS_PER_DAY;
    let policy = StorageLifecyclePolicy {
        cold_archive_after_days: Some(14),
        archive_explicitly_archived: true,
        prune_stale_traces_after_days: Some(90),
    };

    // Dry-run reports eligibility without mutating.
    let preview = apply_storage_lifecycle(&data, policy, now_ms, true, None)
        .await
        .unwrap();
    assert!(preview.dry_run);
    assert_eq!(preview.eligible_to_freeze, 1);
    assert_eq!(preview.frozen_sessions, 0);

    // Real Tier 1 freeze moves all hot facts into one compressed archive blob.
    let sweep = apply_storage_lifecycle(&data, policy, now_ms, false, None)
        .await
        .unwrap();
    assert_eq!(sweep.frozen_sessions, 1);
    assert_eq!(sweep.pruned_sessions, 0);
    assert!(sweep.archived_compressed_bytes < sweep.archived_uncompressed_bytes);

    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let (facts, hist, archived, pruned) = data
        .query(SessionTableCounts(owner_json.clone(), session.into()))
        .await
        .unwrap();
    assert_eq!(facts, 0);
    assert_eq!(hist, 0);
    assert!(archived);
    assert_eq!(pruned, 0);

    // Opening history transparently thaws and restores bit-for-bit identical cut & items.
    let cut_after = history.capture().await.unwrap();
    assert_eq!(cut_after, cut_before);
    let page_after = history.page(&cut_after, 0, 100).await.unwrap();
    assert_eq!(page_after.items.len(), page_before.items.len());
    for (a, b) in page_after.items.iter().zip(page_before.items.iter()) {
        assert_eq!(a.sequence, b.sequence);
        assert_eq!(a.recorded, b.recorded);
    }

    let (facts_post, hist_post, archived_post, _) = data
        .query(SessionTableCounts(owner_json, session.into()))
        .await
        .unwrap();
    assert_eq!(facts_post, 4);
    assert_eq!(hist_post, 4);
    assert!(!archived_post);

    // Live continuation on thawed session succeeds cleanly.
    let (_run2, head2, claim2) = fx.admit_at(session, now_ms + 1000).await;
    fx.store
        .append(
            &claim2,
            head2,
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis((now_ms + 2000) as i64),
            )],
            vec![],
        )
        .await
        .unwrap();
    let cut_continued = history.capture().await.unwrap();
    assert!(cut_continued.through_sequence > cut_after.through_sequence);
}

async fn append_completed_attempt_with_first_token(
    fx: &Fixture,
    claim: &DriverClaim,
    head: Head,
    t0: u64,
    tokens: u64,
) -> Head {
    let step = StepId::new();
    let attempt = maka_agent_facts::durable::ModelAttemptId::new();
    let surface = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let req = ContentBlob::json(&step_spec(
        step,
        surface.reference().clone(),
        fx.empty.reference().clone(),
    ))
    .unwrap();
    fx.store
        .append(
            claim,
            head,
            vec![
                Change::new(
                    Fact::StepPrepared {
                        step,
                        request: req.reference().clone(),
                        adjudications: Vec::new(),
                    },
                    UnixMillis((t0 + 5) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared { attempt, step },
                    UnixMillis((t0 + 6) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt,
                        upstream: json!({}),
                    },
                    UnixMillis((t0 + 7) as i64),
                ),
                Change::new(
                    Fact::ModelFirstTokenObserved { attempt },
                    UnixMillis((t0 + 8) as i64),
                ),
                Change::new(Fact::BudgetCharged { tokens }, UnixMillis((t0 + 9) as i64)),
                Change::new(
                    Fact::ModelClosed {
                        attempt,
                        outcome: maka_agent_facts::accounting::Outcome::Success,
                        diagnostic: None,
                        usage: maka_agent_facts::model::ModelUsage::default(),
                        protocol: json!({}),
                    },
                    UnixMillis((t0 + 10) as i64),
                ),
                Change::new(
                    Fact::ModelCleanupObserved {
                        attempt,
                        cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                    },
                    UnixMillis((t0 + 11) as i64),
                ),
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis((t0 + 20) as i64),
                ),
            ],
            vec![fx.empty.clone(), surface, req],
        )
        .await
        .unwrap()
        .head
}

#[tokio::test]
async fn tier2_preserves_canonical_facts_and_diagnostics_bootstrap_across_freeze_and_thaw() {
    let fx = Fixture::open().await;
    let session = "sess-stale-tier2";
    let t0 = 1_700_000_000_000u64;
    let (run, head, claim) = fx.admit_at(session, t0).await;
    let head = append_completed_attempt_with_first_token(&fx, &claim, head, t0, 321).await;
    assert_eq!(head.revision, 9);

    let data = fx.root.data_writer().unwrap();
    let diag_before = maka_agent_state::diagnostics::DiagnosticsStore::new(
        data.clone(),
        fx.owner.clone(),
        session.into(),
    )
    .unwrap();
    let diag_head_before = diag_before.head().await.unwrap();
    assert!(diag_head_before.through > 0);

    let history = SessionHistory::new(data.clone(), fx.owner.clone(), session.into());
    let cut_before = history.capture().await.unwrap();
    let view_before = history.view_at(&cut_before, run).await.unwrap();
    assert_eq!(view_before.tokens, 321);

    let now_ms = t0 + 100 * MS_PER_DAY;
    let policy = StorageLifecyclePolicy {
        cold_archive_after_days: Some(14),
        archive_explicitly_archived: true,
        prune_stale_traces_after_days: Some(90),
    };

    // Session has no prunable Recall rows: freezes cleanly, marks recall_slimmed=1, and does not
    // delete canonical facts or re-queue itself on subsequent sweeps.
    let sweep = apply_storage_lifecycle(&data, policy, now_ms, false, None)
        .await
        .unwrap();
    assert_eq!(sweep.frozen_sessions, 1);
    assert_eq!(sweep.pruned_sessions, 0);

    let second = apply_storage_lifecycle(&data, policy, now_ms, true, None)
        .await
        .unwrap();
    assert_eq!(second.eligible_to_prune, 0);

    // Owner startup diagnostics bootstrap must succeed without thawing cold-archived sessions.
    fx.store.ensure_diagnostics(fx.owner.clone()).await.unwrap();

    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let (facts, hist, archived, recall_slimmed) = data
        .query(SessionTableCounts(owner_json.clone(), session.into()))
        .await
        .unwrap();
    assert_eq!(facts, 0);
    assert_eq!(hist, 0);
    assert!(archived);
    assert_eq!(recall_slimmed, 1);

    // Thaw restores all 9 canonical facts/revisions, diagnostic_coverage, tokens, and attempts.
    let cut = history.capture().await.unwrap();
    let page = history.page(&cut, 0, 100).await.unwrap();
    assert_eq!(page.items.len(), 9);
    for (idx, item) in page.items.iter().enumerate() {
        assert_eq!(item.recorded.revision, (idx + 1) as u64);
    }
    let view_after = history.view_at(&cut, run).await.unwrap();
    assert_eq!(view_after.tokens, 321);
    assert_eq!(view_after.terminal, Some(Terminal::Completed));
    let loaded = fx.store.find_run(run).await.unwrap().unwrap();
    assert_eq!(loaded.tokens, 321);
    assert_eq!(loaded.attempts.len(), 1);
    fx.store.ensure_diagnostics(fx.owner.clone()).await.unwrap();
    let diag_head_after = diag_before.head().await.unwrap();
    assert_eq!(diag_head_after.through, diag_head_before.through);

    // Admitting a new run on a previously archived & thawed session works seamlessly.
    let (_run2, head2, claim2) = fx.admit_at(session, now_ms + 1000).await;
    fx.store
        .append(
            &claim2,
            head2,
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis((now_ms + 2000) as i64),
            )],
            vec![],
        )
        .await
        .unwrap();
    let cut2 = history.capture().await.unwrap();
    let page2 = history.page(&cut2, 0, 100).await.unwrap();
    assert_eq!(page2.items.len(), 11);
}

#[tokio::test]
async fn safety_guards_skip_active_and_recent_sessions() {
    let fx = Fixture::open().await;
    let t0 = 1_700_000_000_000u64;
    let now_ms = t0 + 30 * MS_PER_DAY;

    // 1. Old but still active (unterminated) session must NEVER be frozen.
    let (_active_run, _head, _claim) = fx.admit_at("sess-active", t0).await;

    // 2. Recent terminated session (only 3 days old vs 14d threshold) must NEVER be frozen.
    let (_recent_run, recent_head, recent_claim) =
        fx.admit_at("sess-recent", now_ms - 3 * MS_PER_DAY).await;
    fx.store
        .append(
            &recent_claim,
            recent_head,
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis((now_ms - 3 * MS_PER_DAY + 10) as i64),
            )],
            vec![],
        )
        .await
        .unwrap();

    let data = fx.root.data_writer().unwrap();
    let sweep = apply_storage_lifecycle(
        &data,
        StorageLifecyclePolicy::default(),
        now_ms,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(sweep.eligible_to_freeze, 0);
    assert_eq!(sweep.frozen_sessions, 0);
    assert_eq!(sweep.pruned_sessions, 0);
}

#[tokio::test]
async fn tier2_stale_trace_pruning_slims_recall_blocks_and_keeps_conversation_searchable() {
    let fx = Fixture::open().await;
    let session = "sess-recall-slim";
    let t0 = 1_700_000_000_000u64;
    let (run, head, claim) = fx.admit_at(session, t0).await;

    let _ = append_completed_attempt_with_first_token(&fx, &claim, head, t0, 42).await;

    let data = fx.root.data_writer().unwrap();
    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let run_str = run.to_string();

    // Seed agent_recall_messages with conversation rows + heavy tool_result/tool_call/internal rows
    // and pack them into agent_recall_blocks + agent_recall_terms.
    struct SeedRecall {
        owner_json: String,
        session: String,
        run: String,
        t0: i64,
    }
    impl maka_event_log::writeback::Statement for SeedRecall {
        type Value = i64;
        type Output = i64;
        fn execute(
            &self,
            c: &Connection,
        ) -> Result<maka_event_log::writeback::Prepared<i64>, maka_event_log::StoreError> {
            let ns_id: i64 = c.query_row(
                "SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2",
                rusqlite::params![self.owner_json, self.session],
                |r| r.get(0),
            )?;
            let rows = [
                (1i64, 0i64, r#""user""#, 0i64, "needle_user_question_alpha"),
                (1, 1, r#""assistant""#, 1, "needle_internal_thought_beta"),
                (1, 2, r#""tool_call""#, 0, "needle_tool_call_gamma"),
                (1, 3, r#""tool_result""#, 0, "needle_tool_stdout_delta"),
                (2, 0, r#""assistant""#, 0, "needle_assistant_answer_omega"),
            ];
            for (seq, ord, role, internal, body) in rows {
                c.execute(
                    "INSERT INTO agent_recall_messages(
                         namespace_id, sequence, ordinal, run, turn, message, at, role,
                         body, body_encoding, body_bytes,
                         fields_json, fields_encoding, origin_json, internal,
                         attachments, references_json, references_encoding
                     ) VALUES(?1,?2,?3,?4,'t1',?5,?6,?7,?8,0,?9,'[]',0,NULL,?10,'[]','[]',0)",
                    rusqlite::params![
                        ns_id,
                        seq,
                        ord,
                        self.run,
                        format!("m-{seq}-{ord}"),
                        self.t0,
                        role,
                        body.as_bytes(),
                        body.len() as i64,
                        internal,
                    ],
                )?;
                let id = c.last_insert_rowid();
                c.execute(
                    "INSERT INTO agent_recall_terms(rowid, grams) VALUES(?1, ?2)",
                    rusqlite::params![-id, body],
                )?;
            }
            Ok(maka_event_log::writeback::Prepared {
                value: ns_id,
                notification: Default::default(),
                changed: true,
            })
        }
        fn committed(value: i64) -> i64 {
            value
        }
        fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
            false
        }
    }
    let ns_id = data
        .write(SeedRecall {
            owner_json: owner_json.clone(),
            session: session.into(),
            run: run_str,
            t0: t0 as i64,
        })
        .await
        .unwrap();

    // Run Tier 1 + Tier 2 lifecycle sweep (100 days old).
    let now_ms = t0 + 100 * MS_PER_DAY;
    let sweep = apply_storage_lifecycle(
        &data,
        StorageLifecyclePolicy::default(),
        now_ms,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(sweep.frozen_sessions, 1);
    assert_eq!(sweep.pruned_sessions, 1);

    // Verify Recall dropped tool_result/tool_call/internal=1, kept user+assistant visible,
    // repacked into compact block(s), and stayed searchable via FTS5 without thawing!
    struct VerifySlimRecall(i64, String, String);
    impl Query for VerifySlimRecall {
        type Output = ();
        fn execute(self, c: &Connection) -> Result<(), maka_event_log::StoreError> {
            assert!(is_archived_sync(c, &self.1, &self.2)?);
            let kept_roles: Vec<(String, i64, Option<i64>)> = c
                .prepare("SELECT role, internal, block_id FROM agent_recall_messages WHERE namespace_id=?1 ORDER BY id")?
                .query_map([self.0], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
            assert_eq!(kept_roles.len(), 2);
            assert_eq!(kept_roles[0].0, r#""user""#);
            assert_eq!(kept_roles[0].1, 0);
            assert!(kept_roles[0].2.is_some());
            assert_eq!(kept_roles[1].0, r#""assistant""#);
            assert_eq!(kept_roles[1].1, 0);
            assert!(kept_roles[1].2.is_some());

            let block_count: i64 = c.query_row(
                "SELECT COUNT(*) FROM agent_recall_blocks WHERE namespace_id=?1",
                [self.0],
                |r| r.get(0),
            )?;
            assert_eq!(block_count, 1);

            // Check FTS5: surviving conversation block must have postings, old loose negative rowids must be gone.
            let loose_fts: i64 = c.query_row(
                "SELECT COUNT(*) FROM agent_recall_terms WHERE rowid < 0",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(loose_fts, 0);
            let block_fts: i64 = c.query_row(
                "SELECT COUNT(*) FROM agent_recall_terms WHERE rowid > 0",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(block_fts, 1);
            Ok(())
        }
    }
    data.query(VerifySlimRecall(ns_id, owner_json, session.into()))
        .await
        .unwrap();
}

#[tokio::test]
async fn tier2_preserves_tool_return_json_updates_accepted_envelope_and_keeps_external_deltas() {
    let fx = Fixture::open().await;
    let session = "ma_test_cold_tool_return_contract";
    let t0 = 1_700_000_000_000u64;
    let (run, head, claim) = fx.admit_at(session, t0).await;

    // Seed a real ToolReturn JSON blob (>= 4 KiB stdout) referenced by BOTH LocalToolReturned
    // and a ToolResultAccepted envelope, plus an ExternalTaskObserved OutputDelta (assistant text).
    let huge_stdout = "line-of-compiler-output\n".repeat(400);
    let tool_return_json = serde_json::to_vec(&json!({
        "schemaVersion": SCHEMA_VERSION,
        "artifacts": [],
        "body": {
            "kind": "completed",
            "is_error": false,
            "value": {
                "output": {
                    "stdout": huge_stdout,
                    "stderr": ""
                }
            }
        }
    }))
    .unwrap();
    let tool_return_blob = ContentBlob::new(tool_return_json);
    let tool_return_ref = tool_return_blob.reference().clone();

    let accepted_env_json = serde_json::to_vec(&json!({
        "kind": "local",
        "result": {
            "digest": tool_return_ref.digest,
            "bytes": tool_return_ref.bytes,
        }
    }))
    .unwrap();
    let accepted_env_blob = ContentBlob::new(accepted_env_json);
    let accepted_env_ref = accepted_env_blob.reference().clone();

    let step = StepId::new();
    let attempt_0 = maka_agent_facts::durable::ModelAttemptId::new();
    let attempt = maka_agent_facts::durable::ModelAttemptId::new();
    let surface_blob = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let req_spec = step_spec(
        step,
        surface_blob.reference().clone(),
        fx.empty.reference().clone(),
    );
    let req_blob = ContentBlob::json(&req_spec).unwrap();
    let req_ref = req_blob.reference().clone();

    let tool = maka_agent_facts::durable::ToolKey {
        attempt,
        call: "call-1".into(),
    };
    fx.store
        .append(
            &claim,
            head,
            vec![
                Change::new(
                    Fact::StepPrepared {
                        step,
                        request: req_ref,
                        adjudications: vec![],
                    },
                    UnixMillis((t0 + 2) as i64),
                ),
                // First attempt fails and charges a retry so find_run exercises retry projection loading.
                Change::new(
                    Fact::ModelAttemptPrepared {
                        attempt: attempt_0,
                        step,
                    },
                    UnixMillis((t0 + 2) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt: attempt_0,
                        upstream: json!({}),
                    },
                    UnixMillis((t0 + 2) as i64),
                ),
                Change::new(
                    Fact::ModelClosed {
                        attempt: attempt_0,
                        outcome: maka_agent_facts::accounting::Outcome::Error,
                        diagnostic: Some("transient_429".into()),
                        usage: maka_agent_facts::model::ModelUsage::default(),
                        protocol: json!({}),
                    },
                    UnixMillis((t0 + 2) as i64),
                ),
                Change::new(
                    Fact::AttemptRecoveryRecorded {
                        attempt: attempt_0,
                        recovery: maka_agent_facts::durable::AttemptRecovery::FrozenRetrySafe {
                            not_before: None,
                        },
                    },
                    UnixMillis((t0 + 2) as i64),
                ),
                Change::new(
                    Fact::ModelCleanupObserved {
                        attempt: attempt_0,
                        cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                    },
                    UnixMillis((t0 + 2) as i64),
                ),
                Change::new(
                    Fact::RetryCharged {
                        attempt: attempt_0,
                        phase:
                            maka_agent_facts::model::retry_transport::RetryTransportPhase::Primary,
                        due_at: UnixMillis((t0 + 3) as i64),
                        diagnostic: "transient_429".into(),
                    },
                    UnixMillis((t0 + 2) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared { attempt, step },
                    UnixMillis((t0 + 3) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt,
                        upstream: json!({}),
                    },
                    UnixMillis((t0 + 4) as i64),
                ),
                Change::new(
                    Fact::ModelObserved {
                        attempt,
                        index: 0,
                        part: maka_agent_facts::model::ModelPart::ToolCall {
                            call: maka_agent_facts::model::ModelToolCall {
                                id: "call-1".into(),
                                name: "Shell".into(),
                                input: maka_agent_facts::model::ToolInput::Json(
                                    json!({"command": "echo hi"}),
                                ),
                                provider_options: None,
                                provider_executed: false,
                            },
                        },
                        continuation: None,
                    },
                    UnixMillis((t0 + 5) as i64),
                ),
                Change::new(
                    Fact::ModelClosed {
                        attempt,
                        outcome: maka_agent_facts::accounting::Outcome::Success,
                        diagnostic: None,
                        usage: maka_agent_facts::model::ModelUsage::default(),
                        protocol: json!({}),
                    },
                    UnixMillis((t0 + 6) as i64),
                ),
                Change::new(
                    Fact::ModelCleanupObserved {
                        attempt,
                        cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                    },
                    UnixMillis((t0 + 7) as i64),
                ),
                Change::new(
                    Fact::ToolDecided {
                        tool: tool.clone(),
                        decision: maka_agent_facts::durable::ToolDecision::Approved {
                            input: fx.empty.reference().clone(),
                            resources: vec![],
                            approval: None,
                            display: maka_agent_facts::durable::ToolDisplay {
                                title: None,
                                presentation: None,
                            },
                            semantics: maka_agent_facts::tools::ToolSemantics::Parallel,
                        },
                    },
                    UnixMillis((t0 + 8) as i64),
                ),
                Change::new(
                    Fact::ToolAdmitted { tool: tool.clone() },
                    UnixMillis((t0 + 9) as i64),
                ),
                Change::new(
                    Fact::LocalToolReturned {
                        tool: tool.clone(),
                        settlement: maka_agent_facts::tool_call::ToolSettlement::Returned,
                        result: tool_return_ref.clone(),
                        is_error: false,
                        cell_observation: None,
                    },
                    UnixMillis((t0 + 10) as i64),
                ),
                Change::new(
                    Fact::ToolResultAccepted {
                        tool,
                        result: accepted_env_ref.clone(),
                        outcome: maka_agent_facts::durable::AcceptedResult::Succeeded,
                    },
                    UnixMillis((t0 + 15) as i64),
                ),
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis((t0 + 25) as i64),
                ),
            ],
            vec![
                fx.empty.clone(),
                surface_blob,
                req_blob,
                tool_return_blob,
                accepted_env_blob,
            ],
        )
        .await
        .unwrap();

    // Also attach a pin-only blob (e.g. Computer capture stored in agent_content_pins without
    // a history content ref) to verify Tier 1+2 preserves every content pin losslessly.
    let data = fx.root.data_writer().unwrap();
    let capture_bytes = b"computer-capture-payload-lossless".to_vec();
    let capture_blob = ContentBlob::new(capture_bytes.clone());
    let capture_ref = capture_blob.reference().clone();
    struct InsertPinOnlyBlob(String, String, Vec<u8>);
    impl maka_event_log::writeback::Statement for InsertPinOnlyBlob {
        type Value = ();
        type Output = ();
        fn execute(
            &self,
            c: &Connection,
        ) -> Result<maka_event_log::writeback::Prepared<()>, maka_event_log::StoreError> {
            let cid = maka_event_log::content::put(c, &self.1, &self.2)?;
            c.execute(
                "INSERT OR IGNORE INTO agent_content_pins(run, content_id) VALUES(?1, ?2)",
                rusqlite::params![self.0, cid],
            )?;
            Ok(maka_event_log::writeback::Prepared {
                value: (),
                notification: Default::default(),
                changed: true,
            })
        }
        fn committed(_: ()) {}
        fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
            false
        }
    }
    data.write(InsertPinOnlyBlob(
        run.to_string(),
        capture_ref.digest.clone(),
        capture_bytes.clone(),
    ))
    .await
    .unwrap();

    // Turn B: issues a model request that persists Turn A's exact HistoryCut inside RequestSource.
    let history = SessionHistory::new(data.clone(), fx.owner.clone(), session.into());
    let cut_a = history.capture().await.unwrap();
    let (run_b, head_b, claim_b) = fx.admit_at(session, t0 + 100).await;
    let step_b = StepId::new();
    let surface_b = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let source_capture_b = ContentBlob::json(&maka_agent_facts::history_snapshot::RequestSource {
        cut: cut_a.clone(),
        current: cut_a.clone(),
        current_revision: head_b.revision,
    })
    .unwrap();
    let mut req_spec_b = step_spec(
        step_b,
        surface_b.reference().clone(),
        fx.empty.reference().clone(),
    );
    req_spec_b.source_capture = source_capture_b.reference().clone();
    req_spec_b
        .request_contents
        .push(source_capture_b.reference().clone());
    let req_blob_b = ContentBlob::json(&req_spec_b).unwrap();
    let tail_b = fx
        .store
        .append(
            &claim_b,
            head_b,
            vec![
                Change::new(
                    Fact::StepPrepared {
                        step: step_b,
                        request: req_blob_b.reference().clone(),
                        adjudications: vec![],
                    },
                    UnixMillis((t0 + 102) as i64),
                ),
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis((t0 + 110) as i64),
                ),
            ],
            vec![fx.empty.clone(), surface_b, source_capture_b, req_blob_b],
        )
        .await
        .unwrap()
        .head;
    let cut_b = history.capture().await.unwrap();

    // Freeze (Tier 1) + stale Recall check (Tier 2): canonical archive stays 100% lossless.
    let now_ms = t0 + 100 * MS_PER_DAY;
    let sweep = apply_storage_lifecycle(
        &data,
        StorageLifecyclePolicy::default(),
        now_ms,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(sweep.frozen_sessions, 1);

    // A mismatched-session scoped lookup MUST return None WITHOUT thawing the cold session.
    assert!(
        fx.store
            .find_run_in_session(&fx.owner, "ma_other_session", run)
            .await
            .unwrap()
            .is_none()
    );
    let owner_json_chk = serde_json::to_string(&fx.owner).unwrap();
    let (_, _, still_archived, _) = data
        .query(SessionTableCounts(owner_json_chk, session.into()))
        .await
        .unwrap();
    assert!(
        still_archived,
        "mismatched find_run_in_session must not thaw another session"
    );

    // Matching scoped lookup directly from frozen state auto-thaws and loads retry projections.
    let loaded_from_cold = fx
        .store
        .find_run_in_session(&fx.owner, session, run)
        .await
        .unwrap()
        .expect("find_run_in_session auto-thaws matching cold run");
    assert_eq!(loaded_from_cold.terminal, Some(Terminal::Completed));
    assert_eq!(loaded_from_cold.retries, 1);

    // Re-freeze and verify SessionHistory::successor auto-thaws directly from frozen state.
    struct InsertSuccessor(String, String, String);
    impl maka_event_log::writeback::Statement for InsertSuccessor {
        type Value = ();
        type Output = ();
        fn execute(
            &self,
            c: &Connection,
        ) -> Result<maka_event_log::writeback::Prepared<()>, maka_event_log::StoreError> {
            c.execute(
                "INSERT INTO agent_continuation_successors(source_run, run, admission) VALUES(?1, ?2, ?3)",
                rusqlite::params![self.0, self.1, self.2],
            )?;
            Ok(maka_event_log::writeback::Prepared {
                value: (),
                notification: Default::default(),
                changed: true,
            })
        }
        fn committed(_: ()) {}
        fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
            false
        }
    }
    let run_b_admit_fact: String = data
        .query(ReadFirstFactId(run_b.to_string()))
        .await
        .unwrap();
    data.write(InsertSuccessor(
        run.to_string(),
        run_b.to_string(),
        run_b_admit_fact,
    ))
    .await
    .unwrap();
    let refreeze = apply_storage_lifecycle(
        &data,
        StorageLifecyclePolicy::default(),
        now_ms + MS_PER_DAY,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(refreeze.frozen_sessions, 1);

    // Calling successor directly on a frozen session must auto-thaw and return Some(run_b).
    assert_eq!(history.successor(run).await.unwrap(), Some(run_b));

    // Re-freeze once more and call continuation_source directly from frozen state.
    let refreeze2 = apply_storage_lifecycle(
        &data,
        StorageLifecyclePolicy::default(),
        now_ms + 2 * MS_PER_DAY,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(refreeze2.frozen_sessions, 1);
    let cont = history
        .continuation_source(run_b, tail_b.revision)
        .await
        .unwrap();
    assert_eq!(cont.base, cut_a);

    // Verify canonical ToolReturn, ToolResultAccepted, agent_tools projection, and pin-only
    // computer capture blob survived byte-for-byte intact.
    let cut = history.capture().await.unwrap();
    assert_eq!(cut, cut_b);
    struct ReadFirstFactId(String);
    impl Query for ReadFirstFactId {
        type Output = String;
        fn execute(self, c: &Connection) -> Result<String, maka_event_log::StoreError> {
            Ok(c.query_row(
                "SELECT id FROM agent_facts WHERE run=?1 ORDER BY revision ASC LIMIT 1",
                [&self.0],
                |r| r.get(0),
            )?)
        }
    }
    struct VerifyLosslessArchive {
        run: String,
        tool_digest: String,
        env_digest: String,
        capture_digest: String,
        expected_stdout: String,
        expected_capture: Vec<u8>,
    }
    impl Query for VerifyLosslessArchive {
        type Output = maka_agent_state::fold::Tool;
        fn execute(
            self,
            c: &Connection,
        ) -> Result<maka_agent_state::fold::Tool, maka_event_log::StoreError> {
            let tr_bytes = maka_event_log::content::read(c, &self.tool_digest)?
                .expect("original ToolReturn blob preserved losslessly");
            let tr_doc: serde_json::Value = serde_json::from_slice(&tr_bytes).unwrap();
            assert_eq!(
                tr_doc["body"]["value"]["output"]["stdout"].as_str(),
                Some(self.expected_stdout.as_str())
            );
            let env_bytes = maka_event_log::content::read(c, &self.env_digest)?
                .expect("original ToolResultAccepted envelope preserved losslessly");
            let env_doc: serde_json::Value = serde_json::from_slice(&env_bytes).unwrap();
            assert_eq!(
                env_doc["result"]["digest"].as_str(),
                Some(self.tool_digest.as_str())
            );
            let cap = maka_event_log::content::read(c, &self.capture_digest)?
                .expect("pin-only capture blob preserved losslessly");
            assert_eq!(cap, self.expected_capture);
            let tool_body: String = c.query_row(
                "SELECT maka_content_text(body, body_encoding) FROM agent_tools WHERE run = ?1 LIMIT 1",
                [&self.run],
                |r| r.get(0),
            )?;
            Ok(serde_json::from_str(&tool_body).unwrap())
        }
    }
    let projected_tool = data
        .query(VerifyLosslessArchive {
            run: run.to_string(),
            tool_digest: tool_return_ref.digest.clone(),
            env_digest: accepted_env_ref.digest.clone(),
            capture_digest: capture_ref.digest.clone(),
            expected_stdout: huge_stdout,
            expected_capture: capture_bytes,
        })
        .await
        .unwrap();
    let loaded = fx.store.find_run(run).await.unwrap().expect("replayed run");
    assert_eq!(loaded.terminal, Some(Terminal::Completed));
    let view_after = history.view_at(&cut, run).await.unwrap();
    assert_eq!(view_after.tools.len(), 1);
    assert_eq!(&projected_tool, view_after.tools.values().next().unwrap());
}

#[tokio::test]
async fn cold_archived_session_recall_search_works_without_thaw_and_removal_cleans_fk() {
    let fx = Fixture::open().await;
    let session = "ma_test_cold_recall_search_and_remove";
    let t0 = 1_700_000_000_000u64;
    let (run, head, claim) = fx.admit_at(session, t0).await;

    let _ = append_completed_attempt_with_first_token(&fx, &claim, head, t0, 15).await;

    let data = fx.root.data_writer().unwrap();
    let owner_json = serde_json::to_string(&fx.owner).unwrap();

    // Register visible session route + Recall index + catalog message so real RecallStore::search
    // and Store::release_removed_session exercise production paths.
    struct SeedRouteAndRecall {
        owner_json: String,
        session: String,
        run: String,
        t0: i64,
    }
    impl maka_event_log::writeback::Statement for SeedRouteAndRecall {
        type Value = i64;
        type Output = i64;
        fn execute(
            &self,
            c: &Connection,
        ) -> Result<maka_event_log::writeback::Prepared<i64>, maka_event_log::StoreError> {
            c.execute(
                "INSERT INTO session_control(id, fingerprint, revision, created_at, updated_at, archived, configuration)
                 VALUES(?1, 'fp-1', 1, ?2, ?2, 0, '{}')",
                rusqlite::params![self.session, self.t0],
            )?;
            c.execute(
                "INSERT INTO session_creations(session_id, creation_id, fingerprint, command, ready, failure, visible)
                 VALUES(?1, 'c-1', 'fp-1', NULL, 1, NULL, 1)",
                rusqlite::params![self.session],
            )?;
            let ns_id: i64 = c.query_row(
                "SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2",
                rusqlite::params![self.owner_json, self.session],
                |r| r.get(0),
            )?;
            let (tail_seq, tail_digest): (i64, String) = c.query_row(
                "SELECT sequence, prefix_digest FROM agent_session_history
                 WHERE namespace_id=?1 ORDER BY sequence DESC LIMIT 1",
                [ns_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        maka_agent_state::session_history::decode_prefix_digest(r.get_ref(1)?)?,
                    ))
                },
            )?;
            let first_seq: i64 = c.query_row(
                "SELECT MIN(sequence) FROM agent_session_history WHERE namespace_id=?1",
                [ns_id],
                |r| r.get(0),
            )?;
            c.execute(
                "INSERT INTO agent_recall_heads(owner, session, sequence, digest)
                 VALUES(?1, ?2, ?3, ?4)",
                rusqlite::params![self.owner_json, self.session, tail_seq, tail_digest],
            )?;
            let body = "unique_quantum_banana_recall_needle";
            let fields = format!(
                r#"[{{"field":"body","start":0,"end":{},"internal":false}}]"#,
                body.len()
            );
            c.execute(
                r#"INSERT INTO agent_recall_messages(
                     namespace_id, sequence, ordinal, run, turn, message, at, role,
                     body, body_encoding, body_bytes,
                     fields_json, fields_encoding, origin_json, internal,
                     attachments, references_json, references_encoding
                 ) VALUES(?1,?2,0,?3,'t1','m-user',?4,'"user"',?5,0,?6,?7,0,NULL,0,'[]','[]',0)"#,
                rusqlite::params![
                    ns_id,
                    first_seq,
                    self.run,
                    self.t0,
                    body.as_bytes(),
                    body.len() as i64,
                    fields.as_bytes(),
                ],
            )?;
            let msg_id = c.last_insert_rowid();
            c.execute(
                "INSERT INTO agent_recall_terms(rowid, grams) VALUES(?1, ?2)",
                rusqlite::params![-msg_id, body],
            )?;
            c.execute(
                r#"INSERT INTO agent_recall_messages(
                     namespace_id, sequence, ordinal, run, turn, message, at, role,
                     body, body_encoding, body_bytes,
                     fields_json, fields_encoding, origin_json, internal,
                     attachments, references_json, references_encoding
                 ) VALUES(?1,?2,1,?3,'t1','m-tool',?4,'"tool_result"',?5,0,?6,?7,0,NULL,0,'[]','[]',0)"#,
                rusqlite::params![
                    ns_id,
                    first_seq,
                    self.run,
                    self.t0,
                    b"pruned_tool_noise_zebra".as_slice(),
                    23i64,
                    br#"[{"field":"body","start":0,"end":23,"internal":false}]"#.as_slice(),
                ],
            )?;
            let tool_msg_id = c.last_insert_rowid();
            c.execute(
                "INSERT INTO agent_recall_terms(rowid, grams) VALUES(?1, ?2)",
                rusqlite::params![-tool_msg_id, "pruned_tool_noise_zebra"],
            )?;
            c.execute(
                "INSERT OR IGNORE INTO agent_catalog_messages(owner, session, sequence, message, at, preview)
                 VALUES(?1, ?2, ?3, 'm-user', ?4, 'preview')",
                rusqlite::params![self.owner_json, self.session, first_seq, self.t0],
            )?;
            Ok(maka_event_log::writeback::Prepared {
                value: ns_id,
                notification: Default::default(),
                changed: true,
            })
        }
        fn committed(value: i64) -> i64 {
            value
        }
        fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
            false
        }
    }
    let ns_id = data
        .write(SeedRouteAndRecall {
            owner_json: owner_json.clone(),
            session: session.into(),
            run: run.to_string(),
            t0: t0 as i64,
        })
        .await
        .unwrap();

    let history = SessionHistory::new(data.clone(), fx.owner.clone(), session.into());
    let cut_before_freeze = history.capture().await.unwrap();
    struct ReadFirstSeqAndFact(i64);
    impl Query for ReadFirstSeqAndFact {
        type Output = (u64, String);
        fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
            c.query_row(
                "SELECT sequence, fact_id FROM agent_session_history WHERE namespace_id=?1 ORDER BY sequence ASC LIMIT 1",
                [self.0],
                |r| Ok((u64::try_from(r.get::<_, i64>(0)?).unwrap(), r.get(1)?)),
            )
            .map_err(Into::into)
        }
    }
    let (first_seq, expected_fact_id) = data.query(ReadFirstSeqAndFact(ns_id)).await.unwrap();

    // Freeze + Tier 2 prune (slims Recall into packed blocks and snapshots fact_id).
    let now_ms = t0 + 100 * MS_PER_DAY;
    let sweep = apply_storage_lifecycle(
        &data,
        StorageLifecyclePolicy::default(),
        now_ms,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(sweep.frozen_sessions, 1);
    assert_eq!(sweep.pruned_sessions, 1);

    // Real RecallStore::search MUST find the archived session WITHOUT thawing it!
    let recall =
        maka_agent_state::recall::RecallStore::new(data.clone(), fx.owner.clone(), "ma_".into())
            .unwrap();
    let stop = tokio_util::sync::CancellationToken::new();
    let batch = recall
        .search(
            maka_agent_state::recall::SearchQuery {
                terms: vec!["unique_quantum_banana_recall_needle".into()],
                session_id: None,
                since: None,
                until: None,
                exclude: None,
                limit: Some(10),
                transcript_only: true,
            },
            0,
            0,
            stop.clone(),
        )
        .await
        .unwrap();
    assert_eq!(
        batch.hits.len(),
        1,
        "archived session must be returned by RecallStore::search; gaps={:?} hits={:?}",
        batch.gaps,
        batch.hits.len()
    );
    assert_eq!(batch.hits[0].session.metadata.id, session);

    // Confirm session is STILL frozen after RecallStore::search (never thawed!).
    struct AssertStillArchived(String, String);
    impl Query for AssertStillArchived {
        type Output = bool;
        fn execute(self, c: &Connection) -> Result<bool, maka_event_log::StoreError> {
            is_archived_sync(c, &self.0, &self.1)
        }
    }
    assert!(
        data.query(AssertStillArchived(owner_json.clone(), session.into()))
            .await
            .unwrap(),
        "RecallStore::search must not thaw cold-archived sessions"
    );

    // SessionHistory::capture() (used by mirror_sync) MUST return the exact HistoryCut WITHOUT thawing.
    let cut_while_cold = history.capture().await.unwrap();
    assert_eq!(cut_while_cold, cut_before_freeze);
    assert!(
        data.query(AssertStillArchived(owner_json.clone(), session.into()))
            .await
            .unwrap(),
        "SessionHistory::capture() must not thaw cold-archived sessions"
    );

    // Memory evidence resolution (memory::CaptureEvidence) MUST succeed on cold-archived + Tier 2
    // slimmed sessions via d.fact_id WITHOUT thawing.
    let evidence = data
        .query(maka_agent_state::memory::CaptureEvidence {
            scope: maka_agent_state::memory::Scope {
                namespace: owner_json.clone(),
                location: "global".into(),
                binding: None,
            },
            selection: maka_agent_facts::memory::MemorySourceSelection {
                session_id: session.into(),
                sequence: first_seq,
                item_index: 0,
                start: 0,
                end: "unique_quantum_banana_recall_needle".len() as u32,
                quote: "unique_quantum_banana_recall_needle".into(),
            },
        })
        .await
        .unwrap();
    assert_eq!(evidence.fact_id.to_string(), expected_fact_id);
    assert!(
        data.query(AssertStillArchived(owner_json.clone(), session.into()))
            .await
            .unwrap(),
        "memory::CaptureEvidence must not thaw cold-archived sessions"
    );

    // Mark the session retired (just as SessionControl does before release_removed_session),
    // then delete the still-frozen session: MUST succeed without FK errors and clean up Recall + catalog rows!
    struct MarkRetired(String);
    impl maka_event_log::writeback::Statement for MarkRetired {
        type Value = ();
        type Output = ();
        fn execute(
            &self,
            c: &Connection,
        ) -> Result<maka_event_log::writeback::Prepared<()>, maka_event_log::StoreError> {
            c.execute(
                "INSERT INTO session_retirements(session_id, remove_session, completed) VALUES(?1, 1, 0)",
                [&self.0],
            )?;
            Ok(maka_event_log::writeback::Prepared {
                value: (),
                notification: Default::default(),
                changed: true,
            })
        }
        fn committed(_: ()) {}
        fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
            false
        }
    }
    data.write(MarkRetired(session.into())).await.unwrap();
    fx.store
        .release_removed_session(fx.owner.clone(), session.into())
        .await
        .unwrap();

    struct AssertCleaned(i64, String, String);
    impl Query for AssertCleaned {
        type Output = ();
        fn execute(self, c: &Connection) -> Result<(), maka_event_log::StoreError> {
            let recall_msgs: i64 = c.query_row(
                "SELECT COUNT(*) FROM agent_recall_messages WHERE namespace_id=?1",
                [self.0],
                |r| r.get(0),
            )?;
            let recall_blks: i64 = c.query_row(
                "SELECT COUNT(*) FROM agent_recall_blocks WHERE namespace_id=?1",
                [self.0],
                |r| r.get(0),
            )?;
            let catalog_msgs: i64 = c.query_row(
                "SELECT COUNT(*) FROM agent_catalog_messages WHERE owner=?1 AND session=?2",
                rusqlite::params![self.1, self.2],
                |r| r.get(0),
            )?;
            assert_eq!(recall_msgs, 0);
            assert_eq!(recall_blks, 0);
            assert_eq!(catalog_msgs, 0);
            Ok(())
        }
    }
    data.query(AssertCleaned(ns_id, owner_json, session.into()))
        .await
        .unwrap();
}

#[tokio::test]
async fn cold_archive_auto_thaws_artifacts_history_views_and_inspection() {
    use maka_agent_facts::artifact::{Artifact, ArtifactKind, ArtifactSource, ToolReturn};
    use maka_agent_facts::durable::{ModelAttemptId, ToolKey};
    use maka_agent_state::artifacts::{ArtifactScope, ArtifactStore, SessionScope};

    let fx = Fixture::open().await;
    let session = "s-cold-reads-and-artifacts";
    let t0 = 1_700_000_000_000u64;
    let (run, head, claim) = fx.admit_at(session, t0).await;
    let turn_id = fx.store.find_run(run).await.unwrap().unwrap().spec.turn_id;

    let step = StepId::new();
    let attempt = ModelAttemptId::new();
    let surface_blob = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let req_blob = ContentBlob::json(&step_spec(
        step,
        surface_blob.reference().clone(),
        fx.empty.reference().clone(),
    ))
    .unwrap();

    let data = fx.root.data_writer().unwrap();
    let artifacts = ArtifactStore::new(data.clone());
    let session_scope = SessionScope {
        owner: fx.owner.clone(),
        session: session.into(),
    };
    let artifact_bytes = b"cold-archive-artifact-payload-bytes-0123456789".to_vec();
    let uploaded = artifacts
        .upload(maka_agent_state::artifacts::Upload::new(
            session_scope.clone(),
            "op-upload-cold-1".into(),
            "logical-cold-1".into(),
            Artifact {
                id: maka_agent_facts::artifact::upload_artifact_id(session, "logical-cold-1"),
                session_id: session.into(),
                turn_id,
                created_at: t0 + 10,
                name: "note.txt".into(),
                kind: ArtifactKind::File,
                size_bytes: artifact_bytes.len() as u64,
                mime_type: Some("text/plain".into()),
                summary: Some(maka_agent_facts::artifact::content_digest(&artifact_bytes)),
                source: ArtifactSource::UserUpload,
            },
            artifact_bytes.clone(),
        ))
        .await
        .unwrap();
    let artifact_id = uploaded.artifact.id.clone();
    let published = uploaded.clone();
    let tool = ToolKey {
        attempt,
        call: "call-art-1".into(),
    };
    let tool_return = ToolReturn {
        schema_version: SCHEMA_VERSION,
        artifacts: vec![published.clone()],
        body: json!({
            "kind": "completed",
            "is_error": false,
            "value": "created artifact"
        }),
    };
    let tool_return_blob = ContentBlob::json(&tool_return).unwrap();
    let accepted_env = ContentBlob::json(&json!({
        "kind": "local",
        "result": tool_return_blob.reference(),
    }))
    .unwrap();

    let admitted_tool = fx
        .store
        .append(
            &claim,
            head,
            vec![
                Change::new(
                    Fact::StepPrepared {
                        step,
                        request: req_blob.reference().clone(),
                        adjudications: vec![],
                    },
                    UnixMillis((t0 + 2) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared { attempt, step },
                    UnixMillis((t0 + 3) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt,
                        upstream: json!({}),
                    },
                    UnixMillis((t0 + 4) as i64),
                ),
                Change::new(
                    Fact::ModelObserved {
                        attempt,
                        index: 0,
                        part: maka_agent_facts::model::ModelPart::ToolCall {
                            call: maka_agent_facts::model::ModelToolCall {
                                id: "call-art-1".into(),
                                name: "Shell".into(),
                                input: maka_agent_facts::model::ToolInput::Json(
                                    json!({"command": "echo hi"}),
                                ),
                                provider_options: None,
                                provider_executed: false,
                            },
                        },
                        continuation: None,
                    },
                    UnixMillis((t0 + 5) as i64),
                ),
                Change::new(
                    Fact::ModelClosed {
                        attempt,
                        outcome: maka_agent_facts::accounting::Outcome::Success,
                        diagnostic: None,
                        usage: maka_agent_facts::model::ModelUsage::default(),
                        protocol: json!({}),
                    },
                    UnixMillis((t0 + 6) as i64),
                ),
                Change::new(
                    Fact::ModelCleanupObserved {
                        attempt,
                        cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                    },
                    UnixMillis((t0 + 7) as i64),
                ),
                Change::new(
                    Fact::ToolDecided {
                        tool: tool.clone(),
                        decision: maka_agent_facts::durable::ToolDecision::Approved {
                            input: fx.empty.reference().clone(),
                            resources: vec![],
                            approval: None,
                            display: maka_agent_facts::durable::ToolDisplay {
                                title: None,
                                presentation: None,
                            },
                            semantics: maka_agent_facts::tools::ToolSemantics::Parallel,
                        },
                    },
                    UnixMillis((t0 + 8) as i64),
                ),
                Change::new(
                    Fact::ToolAdmitted { tool: tool.clone() },
                    UnixMillis((t0 + 9) as i64),
                ),
            ],
            vec![fx.empty.clone(), surface_blob, req_blob],
        )
        .await
        .unwrap()
        .head;
    let tail = fx
        .store
        .append(
            &claim,
            admitted_tool,
            vec![
                Change::new(
                    Fact::LocalToolReturned {
                        tool: tool.clone(),
                        settlement: maka_agent_facts::tool_call::ToolSettlement::Returned,
                        result: tool_return_blob.reference().clone(),
                        is_error: false,
                        cell_observation: None,
                    },
                    UnixMillis((t0 + 10) as i64),
                ),
                Change::new(
                    Fact::ToolResultAccepted {
                        tool,
                        result: accepted_env.reference().clone(),
                        outcome: maka_agent_facts::durable::AcceptedResult::Succeeded,
                    },
                    UnixMillis((t0 + 15) as i64),
                ),
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis((t0 + 20) as i64),
                ),
            ],
            vec![tool_return_blob, accepted_env],
        )
        .await
        .unwrap()
        .head;

    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let history = SessionHistory::new(data.clone(), fx.owner.clone(), session.into());
    let cut = history.capture().await.unwrap();
    let now_ms = t0 + 100 * MS_PER_DAY;

    let refreeze = || {
        let data = data.clone();
        let owner_json = owner_json.clone();
        async move {
            let out = maka_agent_state::cold_archive::freeze_session(
                &data,
                owner_json,
                session.into(),
                now_ms,
            )
            .await
            .unwrap();
            assert!(
                matches!(
                    out,
                    maka_agent_state::cold_archive::FreezeOutcome::Frozen { .. }
                ),
                "got {out:?}"
            );
        }
    };

    // 1. ArtifactStore::get (run-scoped) auto-thaws
    refreeze().await;
    let run_scope = ArtifactScope {
        owner: fx.owner.clone(),
        session: session.into(),
        run,
        through: tail.revision,
    };
    let got = artifacts
        .get(run_scope.clone(), artifact_id.clone())
        .await
        .unwrap()
        .expect("run-scoped artifact must be readable after cold archive");
    assert_eq!(got.payload, published.payload);

    // 2. ArtifactStore::resolve (session-scoped) auto-thaws
    refreeze().await;
    let resolved = artifacts
        .resolve(session_scope, artifact_id.clone())
        .await
        .unwrap()
        .expect("session-scoped artifact resolve must auto-thaw");
    assert_eq!(resolved.id, artifact_id);

    // 3. ArtifactStore::with_content (FnOnce streaming) auto-thaws
    refreeze().await;
    let streamed = artifacts
        .with_content(run_scope, artifact_id, |_art, reader| {
            let mut buf = Vec::new();
            reader.read_to_end(&mut buf).unwrap();
            buf
        })
        .await
        .unwrap()
        .expect("with_content must auto-thaw and stream artifact bytes");
    assert_eq!(streamed, artifact_bytes);

    // 4. SessionHistory::{view_at, first_message, latest, project_base_plan} auto-thaw
    refreeze().await;
    let view = history.view_at(&cut, run).await.unwrap();
    assert_eq!(view.terminal, Some(Terminal::Completed));

    let expected_first = history.first_message(&cut).await.unwrap().map(|s| s.run);
    refreeze().await;
    let first = history.first_message(&cut).await.unwrap();
    assert_eq!(first.map(|s| s.run), expected_first);

    refreeze().await;
    let latest = history.latest(&cut).await.unwrap();
    assert_eq!(latest.map(|s| s.run), Some(run));

    refreeze().await;
    let _plan = history.project_base_plan(&cut).await.unwrap();

    // 5. session_history::inspection::read auto-thaws across all owners
    refreeze().await;
    let inspected = maka_agent_state::session_history::inspection::read(&data, session)
        .await
        .unwrap();
    assert!(!inspected.facts.is_empty());
}
