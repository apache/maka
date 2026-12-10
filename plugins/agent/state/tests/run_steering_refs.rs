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
        connection_id: "conn-1".into(),
        connection_slug: "fixture".into(),
        model: "fixture".into(),
    }
}

fn worker() -> Option<MessageOrigin> {
    Some(MessageOrigin::BotWorker {
        session_id: "worker-1".into(),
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
}
