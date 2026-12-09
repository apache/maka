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
        RequestSpec, RunId, RunOrigin, RunOwner, RunSpec, SCHEMA_VERSION, StepId, Trigger,
        UnixMillis,
    },
    execution::{CollaborationMode, ModelBinding},
    external_steering::{ExternalSteeringEvent, ExternalSteeringKey},
    input::{DeliveredMessage, MessageInput, RunInput},
    language::Language,
    message::{MessageDisposition, MessageOrigin, Placement, RootSourceMessage, aggregate},
};
use maka_agent_state::{
    Admission, Change, ContentBlob, DriverDomain, Store,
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

async fn open_store(base: &std::path::Path) -> (Arc<RootStore>, Store) {
    let ns = RootNamespaces {
        ownership: base.join("owners"),
        control: base.join("control"),
    };
    let owner = Arc::new(RootOwner::create(&base.join("root"), &ns).unwrap());
    let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    let root = Arc::new(RootStore::open(owner, &catalog).await.unwrap());
    let data = root.data_writer().unwrap();
    let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
    (root, store)
}

fn binding() -> ModelBinding {
    ModelBinding {
        connection_id: "conn-1".into(),
        connection_slug: "fixture".into(),
        model: "fixture".into(),
    }
}

fn run_spec(
    owner: RunOwner,
    session_id: &str,
    backend: BackendSpec,
    input_ref: ContentRef,
    blob_ref: ContentRef,
) -> RunSpec {
    RunSpec {
        schema_version: SCHEMA_VERSION,
        session_id: session_id.into(),
        owner,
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
        memory_admission: Default::default(),
        automatic_memory_epoch: None,
        system_prompt: blob_ref.clone(),
        tool_selection: blob_ref.clone(),
        input: input_ref,
        budget: Budget {
            tokens: None,
            retries: 0,
            deadline: None,
        },
        budget_basis: None,
    }
}

fn make_source(id: &str, text: &str, origin: Option<MessageOrigin>) -> RootSourceMessage {
    let input = MessageInput::from(text.to_owned());
    let digest = input.content_digest().unwrap();
    RootSourceMessage {
        message: DeliveredMessage {
            message_id: id.into(),
            content: input.clone(),
            submitted_content_digest: digest,
            origin,
        },
        unprepared_content: input,
        submitted_placement: Placement::CurrentTurn,
        disposition: MessageDisposition::Steering,
        submitted_intent: None,
    }
}

fn step_spec(
    step: StepId,
    surface_ref: ContentRef,
    blob_ref: ContentRef,
    steering: Vec<ContentRef>,
) -> RequestSpec {
    RequestSpec {
        schema_version: SCHEMA_VERSION,
        step,
        composition: RequestComposition {
            surface: surface_ref,
            dynamic_context: Vec::new(),
            tool_catalog_digest: blob_ref.digest.clone(),
            provider_options: None,
            max_output_tokens: None,
        },
        summary_repair_of: None,
        compaction_recovery: None,
        source_capture: blob_ref.clone(),
        source_digest: blob_ref.digest.clone(),
        effective_source_digest: blob_ref.digest.clone(),
        provenance: blob_ref.clone(),
        tool_contracts: None,
        projection: None,
        adjudications: Vec::new(),
        steering,
        request: blob_ref.clone(),
        protocol: "maka.agent.native.model/v1".into(),
        protocol_version: 1,
        recovery_contract: blob_ref.clone(),
        request_contents: vec![blob_ref],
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
    let temp = tempfile::tempdir().unwrap();
    let (_root, store) = open_store(temp.path()).await;
    let owner: RunOwner = serde_json::from_value(
        json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
    )
    .unwrap();

    let empty_blob = ContentBlob::json(&json!({})).unwrap();
    let surface_blob = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let root_source = make_source("m-root", "initial", None);
    let run_input = RunInput::Message {
        content: root_source.message.content.clone(),
        request_fingerprint: None,
        source_messages: vec![root_source],
    };
    let input_blob = ContentBlob::json(&run_input).unwrap();

    let run = RunId::new();
    let spec = run_spec(
        owner,
        "sess-multistep",
        BackendSpec::Model {
            binding: binding(),
            descriptor: empty_blob.reference().clone(),
        },
        input_blob.reference().clone(),
        empty_blob.reference().clone(),
    );
    let mut head = store
        .admit(Admission::with_identity(
            run,
            spec,
            UnixMillis(1),
            vec![empty_blob.clone(), surface_blob.clone(), input_blob],
        ))
        .await
        .unwrap()
        .head;
    let claim = store.claim(run).await.unwrap();

    let steer_source = make_source(
        "m-steer-step2",
        "steered message",
        Some(MessageOrigin::BotWorker {
            session_id: "worker-1".into(),
        }),
    );
    let steer_blob = ContentBlob::json(&steer_source).unwrap();

    let mut expected_step_refs = Vec::new();
    for (idx, steering) in [Vec::new(), vec![steer_blob.reference().clone()], Vec::new()]
        .into_iter()
        .enumerate()
    {
        let step = StepId::new();
        let req = step_spec(
            step,
            surface_blob.reference().clone(),
            empty_blob.reference().clone(),
            steering,
        );
        let step_blob = ContentBlob::json(&req).unwrap();
        let step_ref = step_blob.reference().clone();
        expected_step_refs.push(step_ref.clone());

        let mut contents = vec![step_blob];
        if idx == 1 {
            contents.push(steer_blob.clone());
        }
        let t = UnixMillis((idx as i64 + 1) * 10);
        head = store
            .append(
                &claim,
                head,
                vec![Change::new(
                    Fact::StepPrepared {
                        step,
                        request: step_ref,
                        adjudications: Vec::new(),
                    },
                    t,
                )],
                contents,
            )
            .await
            .unwrap()
            .head;
    }

    // Sparse frontier & find_run only retain the current step (step 3), omitting historical step 1 & step 2.
    let sparse_frontier = store.frontier(run).await.unwrap();
    assert_eq!(sparse_frontier.steps.len(), 1);
    assert!(
        !sparse_frontier
            .steps
            .values()
            .any(|r| r == &expected_step_refs[1]),
        "sparse frontier is expected to omit historical step 2"
    );
    let sparse_find = store.find_run(run).await.unwrap().unwrap();
    assert_eq!(sparse_find.steps.len(), 1);

    // Complete run_steering_refs returns ALL 3 steps in chronological order, including step 2 with steering.
    let refs = store.run_steering_refs(run).await.unwrap();
    assert_eq!(refs.steps, expected_step_refs);
    assert!(refs.external_steering.is_empty());

    let step2_bytes = store.content(run, refs.steps[1].clone()).await.unwrap();
    let step2: RequestSpec = serde_json::from_slice(&step2_bytes).unwrap();
    assert_eq!(step2.steering, vec![steer_blob.reference().clone()]);
}

#[tokio::test]
async fn run_steering_refs_returns_all_external_steering_batches_in_fact_order() {
    let temp = tempfile::tempdir().unwrap();
    let (_root, store) = open_store(temp.path()).await;
    let owner: RunOwner = serde_json::from_value(
        json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
    )
    .unwrap();
    let session = "sess-ext-steer";

    let empty_blob = ContentBlob::json(&json!({})).unwrap();
    let root_source = make_source("m-root-ext", "start external task", None);
    let run_input = RunInput::Message {
        content: root_source.message.content.clone(),
        request_fingerprint: None,
        source_messages: vec![root_source],
    };
    let input_blob = ContentBlob::json(&run_input).unwrap();
    let run = RunId::new();
    let spec = run_spec(
        owner,
        session,
        BackendSpec::Executor {
            selection: maka_agent_facts::executor::Selection {
                executor: "external".into(),
                settings: Default::default(),
            },
            descriptor: empty_blob.reference().clone(),
        },
        input_blob.reference().clone(),
        empty_blob.reference().clone(),
    );
    let turn_id = spec.turn_id.clone();

    let mut head = store
        .admit(Admission::with_identity(
            run,
            spec.clone(),
            UnixMillis(1),
            vec![empty_blob.clone(), input_blob.clone()],
        ))
        .await
        .unwrap()
        .head;
    let claim = store.claim(run).await.unwrap();

    let task = ExternalTaskId::new();
    head = store
        .append(
            &claim,
            head,
            vec![
                Change::new(
                    Fact::ExternalTaskPrepared {
                        task,
                        descriptor: empty_blob.reference().clone(),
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

    let mut expected_descriptors = Vec::new();
    for (idx, (msg_id, text, origin)) in [
        (
            "m-ext-1",
            "worker steering batch 1",
            Some(MessageOrigin::BotWorker {
                session_id: "worker-ext".into(),
            }),
        ),
        ("m-ext-2", "local user steering batch 2", None),
    ]
    .into_iter()
    .enumerate()
    {
        let queue_state = store.queue().read(session.into()).await.unwrap();
        let req_id = RequestId(format!("req-ext-{idx}"));
        let source = make_source(msg_id, text, origin);
        let source_blob = ContentBlob::json(&source).unwrap();
        let resources_blob = ContentBlob::json(&json!([])).unwrap();
        let queued_input_blob = ContentBlob::json(&RunInput::Message {
            content: source.message.content.clone(),
            request_fingerprint: None,
            source_messages: vec![source.clone()],
        })
        .unwrap();
        let mut q_spec = spec.clone();
        q_spec.trigger = Trigger::Message {
            message_id: msg_id.into(),
        };
        q_spec.input = queued_input_blob.reference().clone();

        let enq_cmd = QueueCommand {
            id: FactId::new(),
            at: UnixMillis((idx as i64 + 1) * 100),
            expected_revision: queue_state.revision,
            edit: QueueEdit::Enqueue {
                request: Box::new(PreparedRequest {
                    id: req_id.clone(),
                    message_id: msg_id.into(),
                    spec: q_spec,
                    source: source_blob.reference().clone(),
                    resources: resources_blob.reference().clone(),
                    required_tools: Default::default(),
                    enqueue_memory_epoch: None,
                }),
                placement: QueuePlacement::Steering {
                    run,
                    expected_head: head,
                },
            },
        };
        store
            .queue()
            .execute(
                session.into(),
                enq_cmd,
                vec![
                    empty_blob.clone(),
                    source_blob.clone(),
                    resources_blob.clone(),
                    queued_input_blob,
                ],
            )
            .await
            .unwrap();

        let steering_prefix = store.queue().steering(session.into(), run).await.unwrap();
        assert_eq!(steering_prefix.entries.len(), 1);
        let agg = aggregate([source.into_attributed_input(Language::EN)].iter());
        let agg_blob = ContentBlob::json(&agg).unwrap();
        let key = ExternalSteeringKey {
            task,
            steering: Uuid::new_v4(),
        };
        let ext_spec = ExternalSteeringSpec {
            schema_version: SCHEMA_VERSION,
            execution: ExecutionIdentity {
                session_id: session.into(),
                turn_id: turn_id.clone(),
                run_id: run,
            },
            key,
            consume: Consume {
                session: session.into(),
                requests: vec![req_id],
                expected_revision: steering_prefix.revision,
            },
            sources: vec![ExternalSteeringSource {
                request: steering_prefix.entries[0].request.id.clone(),
                source: source_blob.reference().clone(),
                resources: resources_blob.reference().clone(),
            }],
            input: agg_blob.reference().clone(),
        };
        let desc_blob = ContentBlob::json(&ext_spec).unwrap();
        let desc_ref = desc_blob.reference().clone();
        expected_descriptors.push(desc_ref.clone());

        let t = UnixMillis((idx as i64 + 1) * 100 + 5);
        head = store
            .append(
                &claim,
                head,
                vec![
                    Change::new(
                        Fact::ExternalSteering {
                            event: ExternalSteeringEvent::Prepared {
                                key,
                                descriptor: desc_ref,
                            },
                        },
                        t,
                    ),
                    Change::new(
                        Fact::ExternalSteering {
                            event: ExternalSteeringEvent::Admitted { key },
                        },
                        t,
                    ),
                ],
                vec![source_blob, resources_blob, agg_blob, desc_blob],
            )
            .await
            .unwrap()
            .head;
    }

    // Frontier only preserves the LAST external steering batch (batch 2), dropping batch 1.
    let frontier = store.frontier(run).await.unwrap();
    let last_steering = frontier
        .external
        .as_ref()
        .and_then(|ext| ext.steering.as_ref())
        .expect("latest external steering");
    assert_eq!(last_steering.descriptor, expected_descriptors[1]);

    // run_steering_refs returns ALL batches in chronological fact order (batch 1 then batch 2).
    let refs = store.run_steering_refs(run).await.unwrap();
    assert!(refs.steps.is_empty());
    assert_eq!(refs.external_steering, expected_descriptors);
}
