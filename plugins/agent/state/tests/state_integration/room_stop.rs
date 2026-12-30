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

//! Real-boundary checks for conservative per-message Room stopping: pending
//! deliveries retract, delivered non-shared Runs receive a session-requested
//! StopRequested without touching unrelated queue items, shared (steered-into)
//! deliveries skip across the whole checkpoint_handoff chain, replied
//! deliveries never stop, and watch watermarks track queue-head changes.

use maka_agent_facts::{
    accounting::{ModelEvidence, Outcome},
    composition::{CompositionSurface, RequestComposition},
    context::{
        CheckpointContent, CheckpointMode, CompactedContext, ContextCheckpoint,
        ModelClosureProtocol, ModelPurpose, PreparedContextBreakdown, SummaryResult, TextSummary,
    },
    durable::{
        BackendSpec, Budget, ContentRef, ExecutionIdentity, Fact, FactId, ModelAttemptId,
        RequestSpec, RunId, RunOrigin, RunOwner, RunSpec, SCHEMA_VERSION, StepId, Terminal,
        Trigger, UnixMillis,
    },
    execution::{CollaborationMode, ModelBinding},
    history_snapshot::RequestSource,
    input::{DeliveredMessage, MessageInput, RunInput},
    language::Language,
    message::{MessageDisposition, Placement as SubmittedPlacement, RootSourceMessage},
    model::{ModelFinishReason, ModelUsage},
    room::{RoomAuthor, RoomDelivery, RoomDeliveryState},
};
use maka_agent_state::{
    Admission, Change, ContentBlob, DriverClaim, DriverDomain, Head, Store,
    queue::{
        Consume, Placement as QueuePlacement, PreparedRequest, QueueCommand, QueueEdit, RequestId,
    },
    room::{Post, RoomStore},
    session_history::SessionHistory,
};
use maka_event_log::{
    RootStore,
    root::{RootNamespaces, RootOwner},
};
use maka_plugin_core::operation::OperationCleanup;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

struct Fixture {
    _temp: tempfile::TempDir,
    root: Arc<RootStore>,
    store: Store,
    rooms: RoomStore,
    owner: RunOwner,
    empty: ContentBlob,
}

impl Fixture {
    async fn open() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let ns = RootNamespaces {
            ownership: base.join("owners"),
            control: base.join("control"),
        };
        let root = Arc::new(
            RootStore::open(
                Arc::new(RootOwner::create(&base.join("root"), &ns).unwrap()),
                &(maka_event_log::ROOT_MIGRATIONS
                    .iter()
                    .chain(maka_agent_state::MIGRATIONS)
                    .copied()
                    .collect::<Vec<_>>()),
            )
            .await
            .unwrap(),
        );
        let data = root.data_writer().unwrap();
        let domain = DriverDomain::new(data.clone()).unwrap();
        let store = Store::new(data.clone(), domain).unwrap();
        let owner: RunOwner = serde_json::from_value(
            json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
        )
        .unwrap();
        let rooms = RoomStore::new(data, owner.clone());
        Self {
            _temp: temp,
            root,
            store,
            rooms,
            owner,
            empty: ContentBlob::json(&json!({})).unwrap(),
        }
    }

    async fn create_room(&self, session: &str) {
        self.root
            .create_session(
                session,
                &format!("fp-{session}"),
                &json!({"title": session}),
                1_000,
            )
            .await
            .unwrap();
        self.root
            .data_writer()
            .unwrap()
            .write(self.rooms.create_statement(session.into()))
            .await
            .unwrap();
    }

    async fn create_session(&self, session: &str) {
        self.root
            .create_session(
                session,
                &format!("fp-{session}"),
                &json!({"title": session}),
                1_000,
            )
            .await
            .unwrap();
    }

    async fn add_member(&self, room: &str, member: &str) {
        self.root
            .data_writer()
            .unwrap()
            .write(self.rooms.add_members_statement(
                room.into(),
                vec![member.into()],
                UnixMillis(1_010),
            ))
            .await
            .unwrap();
    }

    fn spec(&self, session: &str, backend: BackendSpec, input: ContentRef) -> RunSpec {
        let blob = self.empty.reference().clone();
        RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: session.into(),
            owner: self.owner.clone(),
            turn_id: Uuid::new_v4().to_string(),
            origin: RunOrigin::Local,
            trigger: Trigger::Message {
                message_id: "m-root".into(),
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
            backend,
            collaboration: CollaborationMode::Agent,
            language: Language::EN,
            tool_discovery: false,
            allowed_tools: None,
            mcp_revision: None,
            compaction_prompt: None,
            memory_projection: None,
            work_facts_delta: None,
            memory_admission: Default::default(),
            automatic_memory_epoch: None,
            system_prompt: blob.clone(),
            tool_selection: blob,
            input,
            budget: Budget {
                tokens: None,
                retries: 0,
                deadline: None,
            },
            budget_basis: None,
        }
    }

    fn model_backend(&self) -> BackendSpec {
        BackendSpec::Model {
            binding: ModelBinding {
                host_root_id: None,
                connection_id: "conn-1".into(),
                connection_slug: "fixture".into(),
                model: "fixture".into(),
            },
            descriptor: self.empty.reference().clone(),
        }
    }

    fn input(&self) -> ContentBlob {
        ContentBlob::json(&RunInput::Message {
            content: "fixture".to_owned().into(),
            request_fingerprint: None,
            source_messages: Vec::new(),
        })
        .unwrap()
    }

    async fn admit(&self, spec: RunSpec) -> (RunId, Head) {
        let run = RunId::new();
        let commit = self
            .store
            .admit(Admission::with_identity(
                run,
                spec,
                UnixMillis(1_000),
                vec![self.empty.clone(), self.input()],
            ))
            .await
            .unwrap();
        (run, commit.head)
    }

    /// Admits a checkpoint_handoff successor of `source`, mirroring the sealed
    /// handoff: same turn/permission basis, typed handoff input, and the
    /// successor link recorded by admission itself.
    async fn admit_checkpoint_handoff(&self, source: RunId, mut spec: RunSpec) -> (RunId, Head) {
        spec.trigger = Trigger::CheckpointHandoff { source };
        let input = ContentBlob::json(&RunInput::CheckpointHandoff { source }).unwrap();
        spec.input = input.reference().clone();
        let run = RunId::new();
        let commit = self
            .store
            .admit(Admission::with_identity(
                run,
                spec,
                UnixMillis(1_000),
                vec![self.empty.clone(), input],
            ))
            .await
            .unwrap();
        (run, commit.head)
    }

    /// Appends the summary-step machinery and a ContextCompacted fact so the
    /// Run carries a baseline, which checkpoint_handoff admission requires.
    async fn compact_for_handoff(&self, claim: &DriverClaim, head: Head, session: &str) {
        let cut = SessionHistory::new(
            self.root.data_writer().unwrap(),
            self.owner.clone(),
            session.into(),
        )
        .capture()
        .await
        .unwrap();
        let source_capture = ContentBlob::json(&RequestSource {
            cut: cut.clone(),
            current: cut.clone(),
            current_revision: 1,
        })
        .unwrap();
        let provenance = ContentBlob::json(&json!({
            "resumeModel": null,
            "compactionRequest": null,
            "codexPreflight": null,
            "routeIdentity": null,
            "requestCompression": null,
            "estimatedInputTokens": 100,
            "breakdown": PreparedContextBreakdown::default(),
            "modelContext": null,
            "previousCheckpointId": null,
        }))
        .unwrap();
        let summary_step = StepId::new();
        let summary_attempt = ModelAttemptId::new();
        let dummy = self.empty.reference().clone();
        let surface = ContentBlob::json(&CompositionSurface {
            system_prompt: None,
            tools: Vec::new(),
            sources: Vec::new(),
        })
        .unwrap();
        let summary_req = ContentBlob::json(&RequestSpec {
            schema_version: SCHEMA_VERSION,
            step: summary_step,
            composition: RequestComposition {
                surface: surface.reference().clone(),
                dynamic_context: Vec::new(),
                tool_catalog_digest: dummy.digest.clone(),
                provider_options: None,
                max_output_tokens: None,
            },
            summary_repair_of: None,
            compaction_recovery: None,
            required_tool_choice: false,
            required_tool_fallback_of: None,
            source_capture: source_capture.reference().clone(),
            source_digest: dummy.digest.clone(),
            effective_source_digest: dummy.digest.clone(),
            provenance: provenance.reference().clone(),
            tool_contracts: None,
            projection: None,
            adjudications: Vec::new(),
            steering: Vec::new(),
            request: dummy.clone(),
            protocol: "maka.agent.native.model/v1".into(),
            protocol_version: 1,
            recovery_contract: dummy.clone(),
            request_contents: vec![dummy.clone()],
            accounting: ModelEvidence {
                binding: ModelBinding {
                    host_root_id: None,
                    connection_id: "conn-1".into(),
                    connection_slug: "fixture".into(),
                    model: "fixture".into(),
                },
                model_id: "fixture".into(),
                purpose: ModelPurpose::Summary,
                quote: None,
            },
        })
        .unwrap();
        let summary_text = "compacted summary body".to_string();
        let closure = serde_json::to_value(&ModelClosureProtocol {
            model_time_ms: Some(10),
            finish_reason: ModelFinishReason::Stop,
            provider_options: None,
            cache_read_reported: None,
            response_id: None,
            model: Some("fixture".into()),
            timestamp: None,
            compaction: None,
            summary: Some(SummaryResult::Text {
                summary: TextSummary {
                    text: summary_text.clone(),
                },
            }),
        })
        .unwrap();
        let baseline = ContentBlob::json(&CompactedContext {
            source_capture: source_capture.reference().clone(),
            checkpoint: ContextCheckpoint {
                mode: CheckpointMode::Standalone,
                covered_through: cut.through_sequence,
                source_digest: dummy.digest.clone(),
                previous_checkpoint_id: None,
                summary: CheckpointContent::Text(summary_text),
                summary_step_id: summary_step,
            },
            native: None,
            summary_origin: None,
            memory_projection: None,
            work_facts_delta: None,
        })
        .unwrap();
        self.store
            .append(
                claim,
                head,
                vec![
                    Change::new(
                        Fact::StepPrepared {
                            step: summary_step,
                            request: summary_req.reference().clone(),
                            adjudications: Vec::new(),
                        },
                        UnixMillis(1_110),
                    ),
                    Change::new(
                        Fact::ModelAttemptPrepared {
                            attempt: summary_attempt,
                            step: summary_step,
                        },
                        UnixMillis(1_111),
                    ),
                    Change::new(
                        Fact::ModelAttemptAdmitted {
                            attempt: summary_attempt,
                            upstream: json!({}),
                        },
                        UnixMillis(1_112),
                    ),
                    Change::new(
                        Fact::ModelClosed {
                            attempt: summary_attempt,
                            outcome: Outcome::Success,
                            diagnostic: None,
                            usage: ModelUsage {
                                input_tokens: Some(100),
                                output_tokens: Some(20),
                                cache_read_tokens: None,
                                cache_write_tokens: None,
                                reasoning_tokens: None,
                            },
                            protocol: closure,
                        },
                        UnixMillis(1_113),
                    ),
                    Change::new(
                        Fact::ModelCleanupObserved {
                            attempt: summary_attempt,
                            cleanup: OperationCleanup::Confirmed,
                        },
                        UnixMillis(1_113),
                    ),
                    Change::new(
                        Fact::ContextCompacted {
                            baseline: baseline.reference().clone(),
                        },
                        UnixMillis(1_114),
                    ),
                ],
                vec![surface, source_capture, provenance, summary_req, baseline],
            )
            .await
            .unwrap();
    }

    async fn post(&self, room: &str, id: &str, deliveries: Vec<RoomDelivery>) {
        self.root
            .data_writer()
            .unwrap()
            .write(self.rooms.post_statement(Post {
                session: room.into(),
                id: id.into(),
                at: UnixMillis(1_100),
                author: RoomAuthor::Human,
                content: MessageInput::from("stop me".to_owned()),
                reply_to: None,
                mentions: Vec::new(),
                deliveries,
                published_evidence: Vec::new(),
            }))
            .await
            .unwrap();
    }

    /// Posts a reply authored by the given Agent session so the unified
    /// resolver claims it as a `Replied` delivery.
    async fn post_reply(&self, room: &str, id: &str, reply_to: &str, session_id: &str) {
        self.root
            .data_writer()
            .unwrap()
            .write(self.rooms.post_statement(Post {
                session: room.into(),
                id: id.into(),
                at: UnixMillis(1_150),
                author: RoomAuthor::Session {
                    execution: ExecutionIdentity {
                        session_id: session_id.into(),
                        turn_id: Uuid::new_v4().to_string(),
                        run_id: RunId::new(),
                    },
                },
                content: MessageInput::from("done".to_owned()),
                reply_to: Some(reply_to.into()),
                mentions: Vec::new(),
                deliveries: Vec::new(),
                published_evidence: Vec::new(),
            }))
            .await
            .unwrap();
    }

    async fn enqueue(
        &self,
        session: &str,
        mut spec: RunSpec,
        message_id: &str,
        placement: QueuePlacement,
    ) {
        spec.trigger = Trigger::Message {
            message_id: message_id.into(),
        };
        let content: MessageInput = "fixture".to_owned().into();
        let source = ContentBlob::json(&RootSourceMessage {
            message: DeliveredMessage {
                message_id: message_id.into(),
                origin: None,
                submitted_content_digest: content.content_digest().unwrap(),
                content: content.clone(),
            },
            unprepared_content: content,
            submitted_placement: SubmittedPlacement::NextTurn,
            disposition: MessageDisposition::Followup,
            submitted_intent: None,
            from_channel: false,
        })
        .unwrap();
        let queue = self.store.queue();
        let revision = queue.revision(session.into()).await.unwrap();
        queue
            .execute(
                session.into(),
                QueueCommand {
                    id: FactId::new(),
                    at: UnixMillis(1_050),
                    expected_revision: revision,
                    edit: QueueEdit::Enqueue {
                        placement,
                        request: Box::new(PreparedRequest {
                            id: RequestId(message_id.into()),
                            message_id: message_id.into(),
                            enqueue_memory_epoch: None,
                            source: source.reference().clone(),
                            resources: self.empty.reference().clone(),
                            spec,
                            required_tools: Default::default(),
                        }),
                    },
                },
                vec![self.empty.clone(), source, self.input()],
            )
            .await
            .unwrap();
    }

    fn stop(
        &self,
        room: &str,
        message_id: &str,
        member: Option<&str>,
    ) -> maka_agent_state::room::StopMessageStatement {
        self.rooms.stop_message_statement(
            room.into(),
            message_id.into(),
            member.map(str::to_owned),
            b"stop-operation-seed".to_vec(),
            UnixMillis(1_200),
        )
    }

    async fn delivery_states(&self, room: &str, message_id: &str) -> Vec<RoomDeliveryState> {
        self.rooms
            .get(room, message_id)
            .await
            .unwrap()
            .unwrap()
            .delivery_states
    }
}

fn step_spec(
    step: StepId,
    surface: &ContentRef,
    blob: &ContentRef,
    steering: Vec<ContentRef>,
) -> RequestSpec {
    RequestSpec {
        schema_version: SCHEMA_VERSION,
        step,
        composition: RequestComposition {
            surface: surface.clone(),
            dynamic_context: Vec::new(),
            tool_catalog_digest: blob.digest.clone(),
            provider_options: None,
            max_output_tokens: None,
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture: blob.clone(),
        source_digest: blob.digest.clone(),
        effective_source_digest: blob.digest.clone(),
        provenance: blob.clone(),
        tool_contracts: None,
        projection: None,
        adjudications: Vec::new(),
        steering,
        request: blob.clone(),
        protocol: "maka.agent.native.model/v1".into(),
        protocol_version: 1,
        recovery_contract: blob.clone(),
        request_contents: vec![blob.clone()],
        accounting: ModelEvidence {
            binding: ModelBinding {
                host_root_id: None,
                connection_id: "conn-1".into(),
                connection_slug: "fixture".into(),
                model: "fixture".into(),
            },
            model_id: "fixture".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    }
}

#[tokio::test]
async fn stop_pending_followup_room_delivery_retracts_it() {
    let fx = Fixture::open().await;
    fx.create_room("s_room").await;
    let spec = fx.spec(
        "s_agent",
        fx.model_backend(),
        fx.input().reference().clone(),
    );
    fx.enqueue("s_agent", spec, "rm-follow", QueuePlacement::Followup)
        .await;
    fx.post(
        "s_room",
        "m-stop-1",
        vec![RoomDelivery::Accepted {
            session_id: "s_agent".into(),
            message_id: "rm-follow".into(),
        }],
    )
    .await;

    let stopped = fx
        .root
        .data_writer()
        .unwrap()
        .write(fx.stop("s_room", "m-stop-1", None))
        .await
        .unwrap();
    assert_eq!(stopped.retracted, ["s_agent"]);
    assert!(stopped.stopped.is_empty());
    assert!(stopped.skipped_shared.is_empty());
    assert_eq!(
        fx.delivery_states("s_room", "m-stop-1").await,
        [RoomDeliveryState::Stopped {
            session_id: "s_agent".into(),
            message_id: "rm-follow".into(),
        }]
    );
    let queue = fx.store.queue().read("s_agent".into()).await.unwrap();
    assert!(
        queue
            .entries
            .iter()
            .all(|entry| entry.request.id != RequestId("rm-follow".into()))
    );
    assert!(!fx.store.queue().is_holding("s_agent".into()).await.unwrap());

    // Stopping twice is idempotent.
    let again = fx
        .root
        .data_writer()
        .unwrap()
        .write(fx.stop("s_room", "m-stop-1", None))
        .await
        .unwrap();
    assert!(again.retracted.is_empty());
    assert!(again.stopped.is_empty());
}

#[tokio::test]
async fn stop_pending_steering_room_delivery_keeps_direct_run_live() {
    let fx = Fixture::open().await;
    fx.create_room("s_room").await;
    let spec = fx.spec(
        "s_direct",
        fx.model_backend(),
        fx.input().reference().clone(),
    );
    let (run, head) = fx.admit(spec.clone()).await;
    fx.enqueue(
        "s_direct",
        spec,
        "rm-steer",
        QueuePlacement::Steering {
            run,
            expected_head: head,
        },
    )
    .await;
    fx.post(
        "s_room",
        "m-stop-2",
        vec![RoomDelivery::Accepted {
            session_id: "s_direct".into(),
            message_id: "rm-steer".into(),
        }],
    )
    .await;

    let stopped = fx
        .root
        .data_writer()
        .unwrap()
        .write(fx.stop("s_room", "m-stop-2", None))
        .await
        .unwrap();
    assert_eq!(stopped.retracted, ["s_direct"]);
    assert!(stopped.stopped.is_empty());
    let view = fx.store.find_run(run).await.unwrap().unwrap();
    assert!(view.terminal.is_none());
    assert!(!view.stopped);
    assert!(
        !fx.store
            .queue()
            .is_holding("s_direct".into())
            .await
            .unwrap()
    );
    assert_eq!(
        fx.delivery_states("s_room", "m-stop-2").await,
        [RoomDeliveryState::Stopped {
            session_id: "s_direct".into(),
            message_id: "rm-steer".into(),
        }]
    );
}

#[tokio::test]
async fn stop_delivered_room_run_appends_stop_without_retracting_unrelated() {
    let fx = Fixture::open().await;
    fx.create_room("s_room").await;
    let mut spec = fx.spec(
        "s_agent",
        fx.model_backend(),
        fx.input().reference().clone(),
    );
    spec.trigger = Trigger::Message {
        message_id: "rm-run".into(),
    };
    fx.enqueue("s_agent", spec.clone(), "rm-run", QueuePlacement::Followup)
        .await;
    fx.enqueue(
        "s_agent",
        fx.spec(
            "s_agent",
            fx.model_backend(),
            fx.input().reference().clone(),
        ),
        "unrelated",
        QueuePlacement::Followup,
    )
    .await;
    let revision = fx.store.queue().revision("s_agent".into()).await.unwrap();
    let run = RunId::new();
    fx.store
        .admit(
            Admission::with_identity(
                run,
                spec,
                UnixMillis(1_060),
                vec![fx.empty.clone(), fx.input()],
            )
            .with_queue(Consume {
                session: "s_agent".into(),
                requests: vec![RequestId("rm-run".into())],
                expected_revision: revision,
            }),
        )
        .await
        .unwrap();
    fx.post(
        "s_room",
        "m-stop-3",
        vec![RoomDelivery::Accepted {
            session_id: "s_agent".into(),
            message_id: "rm-run".into(),
        }],
    )
    .await;

    let stopped = fx
        .root
        .data_writer()
        .unwrap()
        .write(fx.stop("s_room", "m-stop-3", None))
        .await
        .unwrap();
    assert_eq!(stopped.stopped, ["s_agent"]);
    assert!(stopped.retracted.is_empty());
    let queue = fx.store.queue().read("s_agent".into()).await.unwrap();
    assert!(
        queue
            .entries
            .iter()
            .any(|entry| entry.request.id == RequestId("unrelated".into()))
    );
    // The Room is the recorded requester, so this is not a user Stop and the
    // Session does not enter holding.
    assert!(
        !fx.store
            .queue()
            .preserves_completions_after_stop(run)
            .await
            .unwrap()
    );
    assert!(!fx.store.queue().is_holding("s_agent".into()).await.unwrap());
    assert_eq!(
        fx.delivery_states("s_room", "m-stop-3").await,
        [RoomDeliveryState::Working {
            session_id: "s_agent".into(),
            message_id: "rm-run".into(),
            stoppable: false,
            stopping: true,
        }]
    );

    // Once the Run winds down to cancelled, the delivery reports Stopped.
    let claim = fx.store.claim(run).await.unwrap();
    let view = fx.store.find_run(run).await.unwrap().unwrap();
    fx.store
        .append(
            &claim,
            Head::from(&view),
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Cancelled,
                    diagnostic: None,
                },
                UnixMillis(1_300),
            )],
            Vec::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        fx.delivery_states("s_room", "m-stop-3").await,
        [RoomDeliveryState::Stopped {
            session_id: "s_agent".into(),
            message_id: "rm-run".into(),
        }]
    );
}

#[tokio::test]
async fn stop_shared_steered_room_delivery_is_skipped() {
    let fx = Fixture::open().await;
    fx.create_room("s_room").await;
    let spec = fx.spec(
        "s_direct",
        fx.model_backend(),
        fx.input().reference().clone(),
    );
    let (run, head) = fx.admit(spec.clone()).await;
    let content: MessageInput = "fixture".to_owned().into();
    let steer = ContentBlob::json(&RootSourceMessage {
        message: DeliveredMessage {
            message_id: "rm-steer".into(),
            origin: None,
            submitted_content_digest: content.content_digest().unwrap(),
            content: content.clone(),
        },
        unprepared_content: content,
        submitted_placement: SubmittedPlacement::NextTurn,
        disposition: MessageDisposition::Followup,
        submitted_intent: None,
        from_channel: false,
    })
    .unwrap();
    fx.enqueue(
        "s_direct",
        spec,
        "rm-steer",
        QueuePlacement::Steering {
            run,
            expected_head: head,
        },
    )
    .await;
    let surface = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let step = StepId::new();
    let request = ContentBlob::json(&step_spec(
        step,
        surface.reference(),
        fx.empty.reference(),
        vec![steer.reference().clone()],
    ))
    .unwrap();
    let revision = fx.store.queue().revision("s_direct".into()).await.unwrap();
    let claim = fx.store.claim(run).await.unwrap();
    fx.store
        .append_steering(
            &claim,
            head,
            vec![Change::new(
                Fact::StepPrepared {
                    step,
                    request: request.reference().clone(),
                    adjudications: Vec::new(),
                },
                UnixMillis(1_070),
            )],
            vec![request, steer, surface, fx.empty.clone()],
            Consume {
                session: "s_direct".into(),
                requests: vec![RequestId("rm-steer".into())],
                expected_revision: revision,
            },
        )
        .await
        .unwrap();
    fx.post(
        "s_room",
        "m-stop-4",
        vec![RoomDelivery::Accepted {
            session_id: "s_direct".into(),
            message_id: "rm-steer".into(),
        }],
    )
    .await;

    let stopped = fx
        .root
        .data_writer()
        .unwrap()
        .write(fx.stop("s_room", "m-stop-4", None))
        .await
        .unwrap();
    assert_eq!(stopped.skipped_shared, ["s_direct"]);
    assert!(stopped.stopped.is_empty());
    assert!(stopped.retracted.is_empty());
    let view = fx.store.find_run(run).await.unwrap().unwrap();
    assert!(view.terminal.is_none());
    assert!(!view.stopped);
    assert_eq!(
        fx.delivery_states("s_room", "m-stop-4").await,
        [RoomDeliveryState::Working {
            session_id: "s_direct".into(),
            message_id: "rm-steer".into(),
            stoppable: false,
            stopping: false,
        }]
    );

    // Once that shared direct-chat Run finishes, stopping again does not report it as skipped_shared.
    let view = fx.store.find_run(run).await.unwrap().unwrap();
    fx.store
        .append(
            &claim,
            Head::from(&view),
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis(1_300),
            )],
            Vec::new(),
        )
        .await
        .unwrap();
    let after_finish = fx
        .root
        .data_writer()
        .unwrap()
        .write(fx.stop("s_room", "m-stop-4", None))
        .await
        .unwrap();
    assert!(after_finish.skipped_shared.is_empty());
    assert!(after_finish.stopped.is_empty());
    assert!(after_finish.retracted.is_empty());
}

#[tokio::test]
async fn stop_message_member_scope_stops_only_the_chosen_member() {
    let fx = Fixture::open().await;
    fx.create_room("s_room").await;
    let spec_a = fx.spec(
        "s_member_a",
        fx.model_backend(),
        fx.input().reference().clone(),
    );
    let spec_b = fx.spec(
        "s_member_b",
        fx.model_backend(),
        fx.input().reference().clone(),
    );
    fx.enqueue("s_member_a", spec_a, "rm-x", QueuePlacement::Followup)
        .await;
    fx.enqueue("s_member_b", spec_b, "rm-x", QueuePlacement::Followup)
        .await;
    fx.post(
        "s_room",
        "m-stop-5",
        vec![
            RoomDelivery::Accepted {
                session_id: "s_member_a".into(),
                message_id: "rm-x".into(),
            },
            RoomDelivery::Accepted {
                session_id: "s_member_b".into(),
                message_id: "rm-x".into(),
            },
        ],
    )
    .await;

    let stopped = fx
        .root
        .data_writer()
        .unwrap()
        .write(fx.stop("s_room", "m-stop-5", Some("s_member_b")))
        .await
        .unwrap();
    assert_eq!(stopped.retracted, ["s_member_b"]);
    assert_eq!(
        fx.delivery_states("s_room", "m-stop-5").await,
        [
            RoomDeliveryState::Queued {
                session_id: "s_member_a".into(),
                message_id: "rm-x".into(),
                stoppable: true,
            },
            RoomDeliveryState::Stopped {
                session_id: "s_member_b".into(),
                message_id: "rm-x".into(),
            },
        ]
    );
}

#[tokio::test]
async fn reverse_steered_shared_run_makes_earlier_message_unstoppable() {
    let fx = Fixture::open().await;
    fx.create_room("s_room").await;
    let mut spec = fx.spec(
        "s_agent",
        fx.model_backend(),
        fx.input().reference().clone(),
    );
    spec.trigger = Trigger::Message {
        message_id: "rm-first".into(),
    };
    fx.enqueue(
        "s_agent",
        spec.clone(),
        "rm-first",
        QueuePlacement::Followup,
    )
    .await;
    let revision = fx.store.queue().revision("s_agent".into()).await.unwrap();
    let run = RunId::new();
    let head = fx
        .store
        .admit(
            Admission::with_identity(
                run,
                spec,
                UnixMillis(1_060),
                vec![fx.empty.clone(), fx.input()],
            )
            .with_queue(Consume {
                session: "s_agent".into(),
                requests: vec![RequestId("rm-first".into())],
                expected_revision: revision,
            }),
        )
        .await
        .unwrap()
        .head;
    fx.post(
        "s_room",
        "m-first",
        vec![RoomDelivery::Accepted {
            session_id: "s_agent".into(),
            message_id: "rm-first".into(),
        }],
    )
    .await;

    // A later direct-chat steer is consumed into the same Run R1 (reverse
    // direction), so R1 is no longer exclusive to the Room message.
    fx.enqueue(
        "s_agent",
        fx.spec(
            "s_agent",
            fx.model_backend(),
            fx.input().reference().clone(),
        ),
        "rm-later-steer",
        QueuePlacement::Steering {
            run,
            expected_head: head,
        },
    )
    .await;
    let content: MessageInput = "fixture".to_owned().into();
    let steer = ContentBlob::json(&RootSourceMessage {
        message: DeliveredMessage {
            message_id: "rm-later-steer".into(),
            origin: None,
            submitted_content_digest: content.content_digest().unwrap(),
            content: content.clone(),
        },
        unprepared_content: content,
        submitted_placement: SubmittedPlacement::NextTurn,
        disposition: MessageDisposition::Followup,
        submitted_intent: None,
        from_channel: false,
    })
    .unwrap();
    let surface = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let step = StepId::new();
    let request = ContentBlob::json(&step_spec(
        step,
        surface.reference(),
        fx.empty.reference(),
        vec![steer.reference().clone()],
    ))
    .unwrap();
    let revision = fx.store.queue().revision("s_agent".into()).await.unwrap();
    let claim = fx.store.claim(run).await.unwrap();
    fx.store
        .append_steering(
            &claim,
            head,
            vec![Change::new(
                Fact::StepPrepared {
                    step,
                    request: request.reference().clone(),
                    adjudications: Vec::new(),
                },
                UnixMillis(1_080),
            )],
            vec![request, steer, surface, fx.empty.clone()],
            Consume {
                session: "s_agent".into(),
                requests: vec![RequestId("rm-later-steer".into())],
                expected_revision: revision,
            },
        )
        .await
        .unwrap();

    assert_eq!(
        fx.delivery_states("s_room", "m-first").await,
        [RoomDeliveryState::Working {
            session_id: "s_agent".into(),
            message_id: "rm-first".into(),
            stoppable: false,
            stopping: false,
        }]
    );
    let stopped = fx
        .root
        .data_writer()
        .unwrap()
        .write(fx.stop("s_room", "m-first", None))
        .await
        .unwrap();
    assert_eq!(stopped.skipped_shared, ["s_agent"]);
    assert!(stopped.stopped.is_empty());
    assert!(stopped.retracted.is_empty());
    let view = fx.store.find_run(run).await.unwrap().unwrap();
    assert!(view.terminal.is_none());
    assert!(!view.stopped);
}

#[tokio::test]
async fn replied_live_delivery_is_not_stopped_and_member_scope_leaves_it_untouched() {
    let fx = Fixture::open().await;
    fx.create_room("s_room").await;
    let mut spec = fx.spec(
        "s_agent",
        fx.model_backend(),
        fx.input().reference().clone(),
    );
    spec.trigger = Trigger::Message {
        message_id: "rm-live".into(),
    };
    fx.enqueue("s_agent", spec.clone(), "rm-live", QueuePlacement::Followup)
        .await;
    let revision = fx.store.queue().revision("s_agent".into()).await.unwrap();
    let run = RunId::new();
    fx.store
        .admit(
            Admission::with_identity(
                run,
                spec,
                UnixMillis(1_060),
                vec![fx.empty.clone(), fx.input()],
            )
            .with_queue(Consume {
                session: "s_agent".into(),
                requests: vec![RequestId("rm-live".into())],
                expected_revision: revision,
            }),
        )
        .await
        .unwrap();
    fx.post(
        "s_room",
        "m-live",
        vec![RoomDelivery::Accepted {
            session_id: "s_agent".into(),
            message_id: "rm-live".into(),
        }],
    )
    .await;
    // The live Run replies in the Room before winding down.
    fx.post_reply("s_room", "m-live-reply", "m-live", "s_agent")
        .await;

    assert_eq!(
        fx.delivery_states("s_room", "m-live").await,
        [RoomDeliveryState::Replied {
            session_id: "s_agent".into(),
            message_id: "rm-live".into(),
            reply_message_id: "m-live-reply".into(),
        }]
    );
    let stopped = fx
        .root
        .data_writer()
        .unwrap()
        .write(fx.stop("s_room", "m-live", None))
        .await
        .unwrap();
    assert!(stopped.stopped.is_empty());
    assert!(stopped.retracted.is_empty());
    assert!(stopped.skipped_shared.is_empty());
    let view = fx.store.find_run(run).await.unwrap().unwrap();
    assert!(view.terminal.is_none());
    assert!(!view.stopped);

    // Multi-member: member A replied while live, member B is still queued.
    // Stopping without a member scope retracts only B and leaves A's Run alone.
    let spec_b = fx.spec(
        "s_member_b",
        fx.model_backend(),
        fx.input().reference().clone(),
    );
    fx.enqueue("s_member_b", spec_b, "rm-mixed", QueuePlacement::Followup)
        .await;
    fx.post(
        "s_room",
        "m-mixed",
        vec![
            RoomDelivery::Accepted {
                session_id: "s_agent".into(),
                message_id: "rm-live".into(),
            },
            RoomDelivery::Accepted {
                session_id: "s_member_b".into(),
                message_id: "rm-mixed".into(),
            },
        ],
    )
    .await;
    fx.post_reply("s_room", "m-mixed-reply", "m-mixed", "s_agent")
        .await;
    let stopped = fx
        .root
        .data_writer()
        .unwrap()
        .write(fx.stop("s_room", "m-mixed", None))
        .await
        .unwrap();
    assert_eq!(stopped.retracted, ["s_member_b"]);
    assert!(stopped.stopped.is_empty());
    assert_eq!(
        fx.delivery_states("s_room", "m-mixed").await,
        [
            RoomDeliveryState::Replied {
                session_id: "s_agent".into(),
                message_id: "rm-live".into(),
                reply_message_id: "m-mixed-reply".into(),
            },
            RoomDeliveryState::Stopped {
                session_id: "s_member_b".into(),
                message_id: "rm-mixed".into(),
            },
        ]
    );
    let view = fx.store.find_run(run).await.unwrap().unwrap();
    assert!(view.terminal.is_none());
    assert!(!view.stopped);
}

#[tokio::test]
async fn checkpoint_handoff_successor_run_is_stopped_by_the_origin_message() {
    let fx = Fixture::open().await;
    fx.create_room("s_room").await;
    let mut spec = fx.spec(
        "s_agent",
        fx.model_backend(),
        fx.input().reference().clone(),
    );
    spec.trigger = Trigger::Message {
        message_id: "rm-handoff".into(),
    };
    fx.enqueue(
        "s_agent",
        spec.clone(),
        "rm-handoff",
        QueuePlacement::Followup,
    )
    .await;
    let revision = fx.store.queue().revision("s_agent".into()).await.unwrap();
    let run_a = RunId::new();
    fx.store
        .admit(
            Admission::with_identity(
                run_a,
                spec.clone(),
                UnixMillis(1_060),
                vec![fx.empty.clone(), fx.input()],
            )
            .with_queue(Consume {
                session: "s_agent".into(),
                requests: vec![RequestId("rm-handoff".into())],
                expected_revision: revision,
            }),
        )
        .await
        .unwrap();
    fx.post(
        "s_room",
        "m-handoff",
        vec![RoomDelivery::Accepted {
            session_id: "s_agent".into(),
            message_id: "rm-handoff".into(),
        }],
    )
    .await;

    // R1 completes and a checkpoint_handoff successor R2 takes over live.
    let claim_a = fx.store.claim(run_a).await.unwrap();
    let view_a = fx.store.find_run(run_a).await.unwrap().unwrap();
    fx.compact_for_handoff(&claim_a, Head::from(&view_a), "s_agent")
        .await;
    let view_a = fx.store.find_run(run_a).await.unwrap().unwrap();
    fx.store
        .append(
            &claim_a,
            Head::from(&view_a),
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis(1_120),
            )],
            Vec::new(),
        )
        .await
        .unwrap();
    let (run_b, _head_b) = fx.admit_checkpoint_handoff(run_a, spec).await;

    assert_eq!(
        fx.delivery_states("s_room", "m-handoff").await,
        [RoomDeliveryState::Working {
            session_id: "s_agent".into(),
            message_id: "rm-handoff".into(),
            stoppable: true,
            stopping: false,
        }]
    );
    let stopped = fx
        .root
        .data_writer()
        .unwrap()
        .write(fx.stop("s_room", "m-handoff", None))
        .await
        .unwrap();
    assert_eq!(stopped.stopped, ["s_agent"]);
    assert!(
        !fx.store
            .queue()
            .preserves_completions_after_stop(run_b)
            .await
            .unwrap()
    );
    assert_eq!(
        fx.delivery_states("s_room", "m-handoff").await,
        [RoomDeliveryState::Working {
            session_id: "s_agent".into(),
            message_id: "rm-handoff".into(),
            stoppable: false,
            stopping: true,
        }]
    );

    // Once the successor cancels, the delivery reports Stopped.
    let claim_b = fx.store.claim(run_b).await.unwrap();
    let view_b = fx.store.find_run(run_b).await.unwrap().unwrap();
    fx.store
        .append(
            &claim_b,
            Head::from(&view_b),
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Cancelled,
                    diagnostic: None,
                },
                UnixMillis(1_300),
            )],
            Vec::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        fx.delivery_states("s_room", "m-handoff").await,
        [RoomDeliveryState::Stopped {
            session_id: "s_agent".into(),
            message_id: "rm-handoff".into(),
        }]
    );
}

#[tokio::test]
async fn shared_checkpoint_handoff_successor_run_skips_stopping() {
    let fx = Fixture::open().await;
    fx.create_room("s_room").await;
    let mut spec = fx.spec(
        "s_agent",
        fx.model_backend(),
        fx.input().reference().clone(),
    );
    spec.trigger = Trigger::Message {
        message_id: "rm-handoff2".into(),
    };
    fx.enqueue(
        "s_agent",
        spec.clone(),
        "rm-handoff2",
        QueuePlacement::Followup,
    )
    .await;
    let revision = fx.store.queue().revision("s_agent".into()).await.unwrap();
    let run_a = RunId::new();
    fx.store
        .admit(
            Admission::with_identity(
                run_a,
                spec.clone(),
                UnixMillis(1_060),
                vec![fx.empty.clone(), fx.input()],
            )
            .with_queue(Consume {
                session: "s_agent".into(),
                requests: vec![RequestId("rm-handoff2".into())],
                expected_revision: revision,
            }),
        )
        .await
        .unwrap();
    fx.post(
        "s_room",
        "m-handoff2",
        vec![RoomDelivery::Accepted {
            session_id: "s_agent".into(),
            message_id: "rm-handoff2".into(),
        }],
    )
    .await;
    let claim_a = fx.store.claim(run_a).await.unwrap();
    let view_a = fx.store.find_run(run_a).await.unwrap().unwrap();
    fx.compact_for_handoff(&claim_a, Head::from(&view_a), "s_agent")
        .await;
    let view_a = fx.store.find_run(run_a).await.unwrap().unwrap();
    fx.store
        .append(
            &claim_a,
            Head::from(&view_a),
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis(1_120),
            )],
            Vec::new(),
        )
        .await
        .unwrap();
    let (run_b, head_b) = fx.admit_checkpoint_handoff(run_a, spec).await;

    // A steer consumed into the successor R2 makes the chain shared.
    fx.enqueue(
        "s_agent",
        fx.spec(
            "s_agent",
            fx.model_backend(),
            fx.input().reference().clone(),
        ),
        "rm-handoff2-steer",
        QueuePlacement::Steering {
            run: run_b,
            expected_head: head_b,
        },
    )
    .await;
    let content: MessageInput = "fixture".to_owned().into();
    let steer = ContentBlob::json(&RootSourceMessage {
        message: DeliveredMessage {
            message_id: "rm-handoff2-steer".into(),
            origin: None,
            submitted_content_digest: content.content_digest().unwrap(),
            content: content.clone(),
        },
        unprepared_content: content,
        submitted_placement: SubmittedPlacement::NextTurn,
        disposition: MessageDisposition::Followup,
        submitted_intent: None,
        from_channel: false,
    })
    .unwrap();
    let surface = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let step = StepId::new();
    let request = ContentBlob::json(&step_spec(
        step,
        surface.reference(),
        fx.empty.reference(),
        vec![steer.reference().clone()],
    ))
    .unwrap();
    let revision = fx.store.queue().revision("s_agent".into()).await.unwrap();
    let claim_b = fx.store.claim(run_b).await.unwrap();
    fx.store
        .append_steering(
            &claim_b,
            head_b,
            vec![Change::new(
                Fact::StepPrepared {
                    step,
                    request: request.reference().clone(),
                    adjudications: Vec::new(),
                },
                UnixMillis(1_140),
            )],
            vec![request, steer, surface, fx.empty.clone()],
            Consume {
                session: "s_agent".into(),
                requests: vec![RequestId("rm-handoff2-steer".into())],
                expected_revision: revision,
            },
        )
        .await
        .unwrap();

    assert_eq!(
        fx.delivery_states("s_room", "m-handoff2").await,
        [RoomDeliveryState::Working {
            session_id: "s_agent".into(),
            message_id: "rm-handoff2".into(),
            stoppable: false,
            stopping: false,
        }]
    );
    let stopped = fx
        .root
        .data_writer()
        .unwrap()
        .write(fx.stop("s_room", "m-handoff2", None))
        .await
        .unwrap();
    assert_eq!(stopped.skipped_shared, ["s_agent"]);
    assert!(stopped.stopped.is_empty());
    let view = fx.store.find_run(run_b).await.unwrap().unwrap();
    assert!(view.terminal.is_none());
    assert!(!view.stopped);
}

#[tokio::test]
async fn watch_watermark_tracks_queue_head_changes_for_members() {
    let fx = Fixture::open().await;
    fx.create_room("s_room").await;
    fx.create_session("s_agent").await;
    fx.add_member("s_room", "s_agent").await;
    let spec = fx.spec(
        "s_agent",
        fx.model_backend(),
        fx.input().reference().clone(),
    );
    fx.enqueue("s_agent", spec, "rm-watch", QueuePlacement::Followup)
        .await;
    fx.post(
        "s_room",
        "m-watch",
        vec![RoomDelivery::Accepted {
            session_id: "s_agent".into(),
            message_id: "rm-watch".into(),
        }],
    )
    .await;

    let (_, before) = fx.rooms.watch_watermark("s_room").await.unwrap();
    fx.root
        .data_writer()
        .unwrap()
        .write(fx.stop("s_room", "m-watch", None))
        .await
        .unwrap();
    let (_, after_retract) = fx.rooms.watch_watermark("s_room").await.unwrap();
    assert_ne!(before, after_retract);

    // Consuming a pending steering delivery into a live Run also moves the
    // member queue head, so watchers wake without any Room write.
    let spec_live = fx.spec(
        "s_agent",
        fx.model_backend(),
        fx.input().reference().clone(),
    );
    let (run, head) = fx.admit(spec_live.clone()).await;
    fx.enqueue(
        "s_agent",
        spec_live,
        "rm-watch-steer",
        QueuePlacement::Steering {
            run,
            expected_head: head,
        },
    )
    .await;
    let (_, before_consume) = fx.rooms.watch_watermark("s_room").await.unwrap();
    let content: MessageInput = "fixture".to_owned().into();
    let steer = ContentBlob::json(&RootSourceMessage {
        message: DeliveredMessage {
            message_id: "rm-watch-steer".into(),
            origin: None,
            submitted_content_digest: content.content_digest().unwrap(),
            content: content.clone(),
        },
        unprepared_content: content,
        submitted_placement: SubmittedPlacement::NextTurn,
        disposition: MessageDisposition::Followup,
        submitted_intent: None,
        from_channel: false,
    })
    .unwrap();
    let surface = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let step = StepId::new();
    let request = ContentBlob::json(&step_spec(
        step,
        surface.reference(),
        fx.empty.reference(),
        vec![steer.reference().clone()],
    ))
    .unwrap();
    let revision = fx.store.queue().revision("s_agent".into()).await.unwrap();
    let claim = fx.store.claim(run).await.unwrap();
    fx.store
        .append_steering(
            &claim,
            head,
            vec![Change::new(
                Fact::StepPrepared {
                    step,
                    request: request.reference().clone(),
                    adjudications: Vec::new(),
                },
                UnixMillis(1_160),
            )],
            vec![request, steer, surface, fx.empty.clone()],
            Consume {
                session: "s_agent".into(),
                requests: vec![RequestId("rm-watch-steer".into())],
                expected_revision: revision,
            },
        )
        .await
        .unwrap();
    let (_, after_consume) = fx.rooms.watch_watermark("s_room").await.unwrap();
    assert_ne!(before_consume, after_consume);
}
