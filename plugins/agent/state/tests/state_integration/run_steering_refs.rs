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
    context::ModelPurpose,
    durable::{
        BackendSpec, Budget, ContentRef, ExecutionIdentity, ExternalTaskId, Fact, FactId,
        RequestSpec, RunId, RunOrigin, RunSpec, SCHEMA_VERSION, StepId, Trigger, UnixMillis,
    },
    execution::{CollaborationMode, ModelBinding},
    external_steering::{ExternalSteeringEvent, ExternalSteeringKey},
    input::{DeliveredMessage, MessageInput, RunInput},
    language::Language,
    message::{MessageDisposition, MessageOrigin, Placement, RootSourceMessage, aggregate},
};
use maka_agent_state::{
    Admission, Change, ContentBlob, DriverClaim, DriverDomain, Head, Store,
    external_steering::{ExternalSteeringSource, ExternalSteeringSpec},
    queue::{
        Consume, Placement as QueuePlacement, PreparedRequest, QueueCommand, QueueEdit, RequestId,
    },
};
use maka_event_log::{
    RootStore,
    root::{RootNamespaces, RootOwner},
};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

struct Fixture {
    _temp: tempfile::TempDir,
    _root: Arc<RootStore>,
    store: Store,
    empty: ContentBlob,
}

impl Fixture {
    async fn open() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let owner = RootOwner::create(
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
        let root = Arc::new(RootStore::open(Arc::new(owner), &catalog).await.unwrap());
        let data = root.data_writer().unwrap();
        let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
        Self {
            _temp: temp,
            _root: root,
            store,
            empty: ContentBlob::json(&json!({})).unwrap(),
        }
    }

    fn spec(&self, session: &str, backend: BackendSpec, input: ContentRef) -> RunSpec {
        let blob = self.empty.reference().clone();
        RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: session.into(),
            owner: serde_json::from_value(
                json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
            )
            .unwrap(),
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

    async fn admit(
        &self,
        spec: RunSpec,
        mut contents: Vec<ContentBlob>,
    ) -> (RunId, Head, DriverClaim) {
        let run = RunId::new();
        contents.push(self.empty.clone());
        let head = self
            .store
            .admit(Admission::with_identity(run, spec, UnixMillis(1), contents))
            .await
            .unwrap()
            .head;
        (run, head, self.store.claim(run).await.unwrap())
    }
}

fn binding() -> ModelBinding {
    ModelBinding {
        host_root_id: None,
        connection_id: "conn-1".into(),
        connection_slug: "fixture".into(),
        model: "fixture".into(),
    }
}

fn worker() -> Option<MessageOrigin> {
    Some(MessageOrigin::BakaWorker {
        session_id: "worker-1".into(),
        run_id: None,
    })
}

fn source(id: &str, origin: Option<MessageOrigin>) -> RootSourceMessage {
    let input = MessageInput::from(id.to_owned());
    RootSourceMessage {
        message: DeliveredMessage {
            message_id: id.into(),
            submitted_content_digest: input.content_digest().unwrap(),
            content: input.clone(),
            origin,
        },
        unprepared_content: input,
        submitted_placement: Placement::CurrentTurn,
        disposition: MessageDisposition::Steering,
        submitted_intent: None,
        from_channel: false,
    }
}

fn message_input(source: &RootSourceMessage) -> ContentBlob {
    ContentBlob::json(&RunInput::Message {
        content: source.message.content.clone(),
        request_fingerprint: None,
        source_messages: vec![source.clone()],
    })
    .unwrap()
}

fn step_spec(
    step: StepId,
    surface: ContentRef,
    blob: ContentRef,
    steering: Vec<ContentRef>,
) -> RequestSpec {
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
        request_contents: vec![blob],
        accounting: ModelEvidence {
            binding: binding(),
            model_id: "fixture".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    }
}

#[tokio::test]
async fn run_steering_refs_returns_all_historical_steps_omitted_by_sparse_frontier() {
    let fx = Fixture::open().await;
    let surface = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let input = message_input(&source("m-root", None));
    let spec = fx.spec(
        "sess-multistep",
        BackendSpec::Model {
            binding: binding(),
            descriptor: fx.empty.reference().clone(),
        },
        input.reference().clone(),
    );
    let (run, mut head, claim) = fx.admit(spec, vec![surface.clone(), input]).await;

    let steer = ContentBlob::json(&source("m-steer-step2", worker())).unwrap();
    let mut expected = Vec::new();
    for (at, steering) in [Vec::new(), vec![steer.reference().clone()], Vec::new()]
        .into_iter()
        .enumerate()
    {
        let step = StepId::new();
        let request = ContentBlob::json(&step_spec(
            step,
            surface.reference().clone(),
            fx.empty.reference().clone(),
            steering.clone(),
        ))
        .unwrap();
        expected.push(request.reference().clone());
        let fact = Fact::StepPrepared {
            step,
            request: request.reference().clone(),
            adjudications: Vec::new(),
        };
        let mut contents = vec![request];
        if !steering.is_empty() {
            contents.push(steer.clone());
        }
        head = fx
            .store
            .append(
                &claim,
                head,
                vec![Change::new(fact, UnixMillis(10 * (at as i64 + 1)))],
                contents,
            )
            .await
            .unwrap()
            .head;
    }

    let frontier = fx.store.frontier(run).await.unwrap();
    assert_eq!(frontier.steps.len(), 1);
    assert!(!frontier.steps.values().any(|r| r == &expected[1]));
    assert_eq!(
        fx.store.find_run(run).await.unwrap().unwrap().steps.len(),
        1
    );

    let refs = fx.store.run_steering_refs(run).await.unwrap();
    assert_eq!(refs.steps, expected);
    assert!(refs.external_steering.is_empty());
}

#[tokio::test]
async fn run_steering_refs_returns_all_external_steering_batches_in_fact_order() {
    let fx = Fixture::open().await;
    let session = "sess-ext-steer";
    let input = message_input(&source("m-root-ext", None));
    let spec = fx.spec(
        session,
        BackendSpec::Executor {
            selection: maka_agent_facts::executor::Selection {
                host_root_id: None,
                executor: "external".into(),
                settings: Default::default(),
            },
            descriptor: fx.empty.reference().clone(),
        },
        input.reference().clone(),
    );
    let (run, mut head, claim) = fx.admit(spec.clone(), vec![input]).await;

    let task = ExternalTaskId::new();
    head = fx
        .store
        .append(
            &claim,
            head,
            vec![
                Change::new(
                    Fact::ExternalTaskPrepared {
                        task,
                        descriptor: fx.empty.reference().clone(),
                        live_workspace: false,
                    },
                    UnixMillis(2),
                ),
                Change::new(Fact::ExternalTaskAdmitted { task }, UnixMillis(3)),
            ],
            Vec::new(),
        )
        .await
        .unwrap()
        .head;

    let mut expected = Vec::new();
    for (idx, (message_id, origin)) in [("m-ext-1", worker()), ("m-ext-2", None)]
        .into_iter()
        .enumerate()
    {
        let at = 100 * (idx as i64 + 1);
        let request = RequestId(format!("req-ext-{idx}"));
        let source = source(message_id, origin);
        let source_blob = ContentBlob::json(&source).unwrap();
        let resources = ContentBlob::json(&json!([])).unwrap();
        let queued_input = message_input(&source);
        let mut queued_spec = spec.clone();
        queued_spec.trigger = Trigger::Message {
            message_id: message_id.into(),
        };
        queued_spec.input = queued_input.reference().clone();
        let revision = fx
            .store
            .queue()
            .read(session.into())
            .await
            .unwrap()
            .revision;
        fx.store
            .queue()
            .execute(
                session.into(),
                QueueCommand {
                    id: FactId::new(),
                    at: UnixMillis(at),
                    expected_revision: revision,
                    edit: QueueEdit::Enqueue {
                        request: Box::new(PreparedRequest {
                            id: request.clone(),
                            message_id: message_id.into(),
                            spec: queued_spec,
                            source: source_blob.reference().clone(),
                            resources: resources.reference().clone(),
                            required_tools: Default::default(),
                            enqueue_memory_epoch: None,
                        }),
                        placement: QueuePlacement::Steering {
                            run,
                            expected_head: head,
                        },
                    },
                },
                vec![
                    fx.empty.clone(),
                    source_blob.clone(),
                    resources.clone(),
                    queued_input,
                ],
            )
            .await
            .unwrap();

        let prefix = fx
            .store
            .queue()
            .steering(session.into(), run)
            .await
            .unwrap();
        assert_eq!(prefix.entries.len(), 1);
        let aggregated = ContentBlob::json(&aggregate(
            [source.into_attributed_input(Language::EN)].iter(),
        ))
        .unwrap();
        let key = ExternalSteeringKey {
            task,
            steering: Uuid::new_v4(),
        };
        let descriptor = ContentBlob::json(&ExternalSteeringSpec {
            schema_version: SCHEMA_VERSION,
            execution: ExecutionIdentity {
                session_id: session.into(),
                turn_id: spec.turn_id.clone(),
                run_id: run,
            },
            key,
            consume: Consume {
                session: session.into(),
                requests: vec![request],
                expected_revision: prefix.revision,
            },
            sources: vec![ExternalSteeringSource {
                request: prefix.entries[0].request.id.clone(),
                source: source_blob.reference().clone(),
                resources: resources.reference().clone(),
            }],
            input: aggregated.reference().clone(),
        })
        .unwrap();
        expected.push(descriptor.reference().clone());
        let steering = |event| Change::new(Fact::ExternalSteering { event }, UnixMillis(at + 5));
        head = fx
            .store
            .append(
                &claim,
                head,
                vec![
                    steering(ExternalSteeringEvent::Prepared {
                        key,
                        descriptor: descriptor.reference().clone(),
                    }),
                    steering(ExternalSteeringEvent::Admitted { key }),
                ],
                vec![source_blob, resources, aggregated, descriptor],
            )
            .await
            .unwrap()
            .head;
    }

    let frontier = fx.store.frontier(run).await.unwrap();
    let latest = frontier
        .external
        .as_ref()
        .and_then(|external| external.steering.as_ref())
        .expect("latest external steering");
    assert_eq!(latest.descriptor, expected[1]);

    let refs = fx.store.run_steering_refs(run).await.unwrap();
    assert!(refs.steps.is_empty());
    assert_eq!(refs.external_steering, expected);

    // Verify ExternalSteeringEvent::Admitted sources (worker + human user) are indexed
    // into agent_recall_messages so session history displays mid-turn steered messages.
    let recall = maka_agent_state::recall::RecallStore::new(
        fx._root.data_writer().unwrap(),
        spec.owner.clone(),
        "sess-".into(),
    )
    .unwrap();
    let cut = recall.capture(session.into(), None).await.unwrap();
    let positions = recall
        .positions(
            cut,
            None,
            false,
            false,
            32,
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
    // 1 opening RunAdmitted message + 2 ExternalSteeringEvent::Admitted steered messages.
    assert_eq!(
        positions.len(),
        3,
        "expected opening message plus both ExternalSteeringEvent::Admitted messages in recall positions, got {positions:?}"
    );

    // Capturing a session snapshot and building its Recall navigation index must succeed
    // over the newly indexed ExternalSteeringEvent::Admitted positions (regression for
    // `source position has no Recall document rule` in checkpoint publishing).
    let history = maka_agent_state::session_history::SessionHistory::new(
        fx._root.data_writer().unwrap(),
        spec.owner.clone(),
        session.into(),
    );
    let history_cut = history.capture().await.unwrap();
    let snapshot = history
        .capture_snapshot(
            maka_agent_state::session_history::snapshot::CaptureRequest {
                id: maka_agent_facts::history_snapshot::SnapshotId::new(),
                cut: history_cut,
            },
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
    snapshot
        .ensure_navigation(tokio_util::sync::CancellationToken::new())
        .await
        .expect("snapshot navigation must succeed for ExternalSteeringEvent::Admitted positions");
}

#[tokio::test]
async fn append_local_copy_binds_projected_audio_for_immediate_run_read() {
    use maka_agent_facts::{
        accounting::Outcome,
        artifact::{Artifact, ArtifactKind, ArtifactSource, ToolReturn},
        attachment::StorageRef,
        durable::{ModelAttemptId, ToolDecision, ToolDisplay, ToolKey},
        model::{ModelPart, ModelToolCall, ModelUsage, ToolInput},
        tool_call::ToolSettlement,
        tool_output::{AudioOutput, ProjectionPart},
        tools::ToolSemantics,
    };
    use maka_agent_state::{
        LocalResult,
        artifacts::{ArtifactScope, CopyArtifact, SessionScope, Upload},
    };

    let fx = Fixture::open().await;
    let source_session = "s-source";
    let target_session = "s-target";
    let input = message_input(&source("m-root", None));
    let spec = fx.spec(
        target_session,
        BackendSpec::Model {
            descriptor: fx.empty.reference().clone(),
            binding: binding(),
        },
        input.reference().clone(),
    );
    let owner = spec.owner.clone();

    let wav_bytes: Vec<u8> = vec![
        b'R', b'I', b'F', b'F', 36, 0, 0, 0, b'W', b'A', b'V', b'E', b'f', b'm', b't', b' ', 16, 0,
        0, 0, 1, 0, 1, 0, 0x80, 0x3e, 0, 0, 0, 0x7d, 0, 0, 2, 0, 16, 0, b'd', b'a', b't', b'a', 0,
        0, 0, 0,
    ];
    let logical_id = "op-upload-1";
    let source_artifact = Artifact {
        id: maka_agent_facts::artifact::upload_artifact_id(source_session, logical_id),
        session_id: source_session.into(),
        turn_id: format!("upload_{logical_id}"),
        kind: ArtifactKind::Audio,
        name: "clip.wav".into(),
        mime_type: Some("audio/wav".into()),
        size_bytes: wav_bytes.len() as u64,
        created_at: 1,
        source: ArtifactSource::UserUpload,
        summary: Some(maka_agent_facts::artifact::content_digest(&wav_bytes)),
    };
    fx.store
        .artifacts()
        .upload(Upload::new(
            SessionScope {
                owner: owner.clone(),
                session: source_session.into(),
            },
            logical_id.into(),
            logical_id.into(),
            source_artifact.clone(),
            wav_bytes.clone(),
        ))
        .await
        .unwrap();

    let (run, head, claim) = fx.admit(spec, vec![input]).await;
    let surface = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let step = StepId::new();
    let attempt = ModelAttemptId::new();
    let tool = ToolKey {
        attempt,
        call: "call-recall-1".into(),
    };
    let request_blob = ContentBlob::json(&step_spec(
        step,
        surface.reference().clone(),
        fx.empty.reference().clone(),
        Vec::new(),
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
                        request: request_blob.reference().clone(),
                        adjudications: Vec::new(),
                    },
                    UnixMillis(2),
                ),
                Change::new(Fact::ModelAttemptPrepared { step, attempt }, UnixMillis(2)),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt,
                        upstream: json!({}),
                    },
                    UnixMillis(2),
                ),
                Change::new(
                    Fact::ModelObserved {
                        attempt,
                        index: 0,
                        part: ModelPart::ToolCall {
                            call: ModelToolCall {
                                id: tool.call.clone(),
                                name: "RecallMaterial".into(),
                                input: ToolInput::from_json("{}".into()),
                                provider_executed: false,
                                provider_options: None,
                            },
                        },
                        continuation: None,
                    },
                    UnixMillis(2),
                ),
                Change::new(
                    Fact::ModelClosed {
                        attempt,
                        outcome: Outcome::Success,
                        diagnostic: None,
                        usage: ModelUsage::default(),
                        protocol: json!({}),
                    },
                    UnixMillis(2),
                ),
                Change::new(
                    Fact::ToolDecided {
                        tool: tool.clone(),
                        decision: ToolDecision::Approved {
                            input: fx.empty.reference().clone(),
                            resources: Vec::new(),
                            approval: None,
                            display: ToolDisplay::default(),
                            semantics: ToolSemantics::Parallel,
                        },
                    },
                    UnixMillis(2),
                ),
                Change::new(Fact::ToolAdmitted { tool: tool.clone() }, UnixMillis(2)),
            ],
            vec![surface, request_blob],
        )
        .await
        .unwrap()
        .head;
    let source_handle = fx
        .store
        .artifacts()
        .copy_source(
            SessionScope {
                owner: owner.clone(),
                session: source_session.into(),
            },
            source_artifact.id.clone(),
        )
        .await
        .unwrap()
        .expect("uploaded source audio");
    let copy = CopyArtifact::new(
        source_handle,
        SessionScope {
            owner: owner.clone(),
            session: target_session.into(),
        },
        "op-recall-audio-1".into(),
        2,
    )
    .for_recall();
    let copied_id = copy.artifact().id.clone();
    let copied_ref = StorageRef::SessionFile {
        session_id: target_session.into(),
        relative_path: copied_id.clone(),
    };

    let tool_return = ToolReturn {
        schema_version: SCHEMA_VERSION,
        body: json!({
            "isError": false,
            "projection": {
                "kind": "content",
                "parts": [ProjectionPart::Audio {
                    audio: AudioOutput {
                        mime_type: "audio/wav".into(),
                        reference: copied_ref,
                    },
                }],
            },
        }),
        artifacts: vec![],
    };
    let result_blob = ContentBlob::json(&tool_return).unwrap();
    let commit = fx
        .store
        .append_local_copy(
            &claim,
            LocalResult {
                head,
                original: Change::new(
                    Fact::LocalToolReturned {
                        tool,
                        settlement: ToolSettlement::Returned,
                        is_error: false,
                        result: result_blob.reference().clone(),
                        cell_observation: None,
                    },
                    UnixMillis(3),
                ),
                contents: vec![result_blob],
                normalized_artifacts: vec![],
            },
            copy,
            &fx._root.data_writer().unwrap(),
        )
        .await
        .unwrap();

    let read_back = fx
        .store
        .artifacts()
        .with_content(
            ArtifactScope {
                owner,
                session: target_session.into(),
                run,
                through: commit.head.revision,
            },
            copied_id,
            |_record, reader| {
                let mut out = Vec::new();
                std::io::Read::read_to_end(reader, &mut out).unwrap();
                Ok::<_, std::convert::Infallible>(out)
            },
        )
        .await
        .expect("copied audio must be bound to Run cut immediately after append_local_copy")
        .expect("copied audio content")
        .unwrap();
    assert_eq!(read_back, wav_bytes);
}
