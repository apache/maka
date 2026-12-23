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
    artifact::ToolReturn,
    cells::*,
    composition::CompositionSurface,
    durable::*,
    execution::ModelBinding,
    input::{DeliveredMessage, MessageInput, RunInput},
    message::{MessageDisposition, Placement, RootSourceMessage},
    model::{ModelPart, TextKind},
    operation::inline_reply,
    tool_call::{RejectionKind, ToolSettlement},
    tool_output::*,
};
use maka_agent_state::{Admission, Change, ContentBlob, DriverClaim, DriverDomain, Head, Store};
use maka_event_log::{
    RootStore,
    root::{RootNamespaces, RootOwner},
};
use maka_plugin_core::operation::*;
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

pub struct Fixture {
    pub root: Arc<RootStore>,
    pub store: Store,
    pub owner: RunOwner,
    pub empty: ContentBlob,
    pub _temp: tempfile::TempDir,
}

pub fn root_namespaces(base: &std::path::Path) -> RootNamespaces {
    RootNamespaces {
        ownership: base.join("owners"),
        control: base.join("control"),
    }
}

pub async fn open_root(owner: Arc<RootOwner>, version: i64) -> RootStore {
    let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .filter(|m| m.version <= version)
        .copied()
        .collect();
    RootStore::open(owner, &catalog).await.unwrap()
}

impl Fixture {
    pub async fn open() -> Self {
        Self::open_through(i64::MAX).await
    }

    pub async fn open_through(version: i64) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let root_owner = RootOwner::create(&base.join("root"), &root_namespaces(base)).unwrap();
        let (root, store) = Self::start(Arc::new(root_owner), version).await;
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

    pub async fn start(owner: Arc<RootOwner>, version: i64) -> (Arc<RootStore>, Store) {
        let root = Arc::new(open_root(owner, version).await);
        let data = root.data_writer().unwrap();
        let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
        (root, store)
    }

    pub fn spec(&self, session: &str, turn_id: &str, input: ContentRef) -> RunSpec {
        let blob = self.empty.reference();
        wire(json!({
            "schemaVersion": SCHEMA_VERSION, "sessionId": session, "turnId": turn_id,
            "owner": self.owner, "origin": {"kind": "local"},
            "trigger": {"kind": "message", "message_id": format!("m-{}", Uuid::new_v4())},
            "workspace": "/tmp",
            "permissionBasis": {
                "boundaryRevision": 1, "binding": {"id": Uuid::new_v4(), "permissionEpoch": 1}
            },
            "permissionCeiling": {"sandbox": {"kind": "disabled"}, "approval": {"kind": "never"}},
            "backend": {"kind": "model", "binding": binding(), "descriptor": blob},
            "collaboration": "agent", "language": "en", "toolDiscovery": false,
            "systemPrompt": blob, "toolSelection": blob, "input": input, "budget": {"retries": 2}
        }))
    }

    pub async fn admit_turn(
        &self,
        session: &str,
        turn_id: &str,
        prompt: &str,
        at_ms: u64,
        backend: Option<BackendSpec>,
    ) -> (RunId, Head, DriverClaim) {
        let input_text = MessageInput::from(prompt.to_string());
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
        let run = RunId::new();
        let mut spec = self.spec(session, turn_id, input.reference().clone());
        if let Some(backend) = backend {
            spec.backend = backend;
        }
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
        host_root_id: None,
        connection_id: "conn-1".into(),
        connection_slug: "fixture".into(),
        model: "fixture".into(),
    }
}

pub fn step_spec(step: StepId, surface: ContentRef, blob: ContentRef) -> RequestSpec {
    wire(json!({
        "schemaVersion": SCHEMA_VERSION, "step": step,
        "composition": {"surface": surface, "dynamicContext": [], "toolCatalogDigest": blob.digest},
        "sourceCapture": blob, "sourceDigest": blob.digest, "effectiveSourceDigest": blob.digest,
        "provenance": blob, "adjudications": [], "steering": [],
        "request": blob, "protocol": "maka.agent.native.model/v1", "protocolVersion": 1,
        "recoveryContract": blob, "requestContents": [blob],
        "accounting": {"binding": binding(), "modelId": "fixture", "purpose": "main"}
    }))
}

pub fn blob(value: &impl serde::Serialize) -> ContentBlob {
    ContentBlob::json(value).unwrap()
}

pub fn wire<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

pub fn recovery(operation: Uuid) -> RecoveryRef {
    let digest = format!("sha256-{}", "a".repeat(64));
    wire(json!({
        "source":{"stateDomain":"a".repeat(64),"deployment":Uuid::new_v4(),"revision":1},
        "namespace":[Uuid::new_v4()], "export":"tools", "method":"run", "operation":operation,
        "fingerprint":digest, "recovery":"journal_v1",
        "contract":{"name":"fixture","version":1,"transport":"local","digest":digest}
    }))
}

#[derive(Debug, PartialEq, Eq)]
pub enum ToolIdentity {
    Model(RunId, ToolKey),
    Executor(RunId, ExternalTaskId, String),
}

#[derive(Debug)]
pub struct ProbeSpec {
    pub term: String,
    pub internal: bool,
    pub transcript: bool,
    pub stage: Option<(ToolIdentity, u8)>,
    pub covered_by: Option<FactId>,
    pub collision_at: Option<FactId>,
    pub receipt_term: Option<String>,
}

impl ProbeSpec {
    pub fn new(term: impl Into<String>) -> Self {
        Self {
            term: term.into(),
            internal: false,
            transcript: true,
            stage: None,
            covered_by: None,
            collision_at: None,
            receipt_term: None,
        }
    }

    pub fn internal(term: impl Into<String>, transcript: bool) -> Self {
        Self {
            internal: true,
            transcript,
            ..Self::new(term)
        }
    }

    pub fn stage(term: impl Into<String>, tool: ToolIdentity, rank: u8) -> Self {
        Self {
            stage: Some((tool, rank)),
            ..Self::new(term)
        }
    }
}

pub struct PendingProbe {
    pub id: FactId,
    pub at: u64,
    pub spec: ProbeSpec,
}

pub struct Turn {
    at: u64,
    pub changes: Vec<Change>,
    pub probes: Vec<PendingProbe>,
}

impl Turn {
    pub fn new(at: u64) -> Self {
        Self {
            at,
            changes: Vec::new(),
            probes: Vec::new(),
        }
    }

    pub fn push(&mut self, fact: Fact) -> FactId {
        let mut change = Change::new(
            fact,
            UnixMillis((self.at + self.changes.len() as u64 + 1) as i64),
        );
        if let Fact::Cell {
            event: CellEvent::Started { cell, .. },
        } = change.fact
        {
            change.id = cell.started_fact_id();
        }
        let id = change.id;
        self.changes.push(change);
        id
    }

    pub fn observe(&mut self, fact: Fact, spec: ProbeSpec) -> FactId {
        let id = self.push(fact);
        self.probes.push(PendingProbe {
            id,
            at: self.at + self.changes.len() as u64,
            spec,
        });
        id
    }

    fn cover(&mut self, previous: FactId, by: FactId) {
        self.probes
            .iter_mut()
            .find(|probe| probe.id == previous)
            .unwrap()
            .spec
            .covered_by = Some(by);
    }
}

pub struct Corpus {
    pub turn: Turn,
    pub contents: Vec<ContentBlob>,
    pub receipt: Value,
    pub evidenced: Vec<FactId>,
    pub host_return: FactId,
    pub completed: Option<FactId>,
}

pub fn model_turn(run: RunId, at: u64, seed: u64, input: &ContentRef) -> Corpus {
    let step = StepId::new();
    let surface = blob(&CompositionSurface {
        system_prompt: None,
        tools: vec![],
        sources: vec![],
    });
    let request = blob(&step_spec(step, surface.reference().clone(), input.clone()));
    let attempt = ModelAttemptId::new();
    let tool = |call: &str| ToolKey {
        attempt,
        call: call.into(),
    };
    let tag = |kind: &str| format!("{kind}-{seed}");
    let reference = recovery(Uuid::new_v4());
    let returned = |reference, value| OperationReply {
        reference,
        receipt: Receipt::Recorded {
            outcome: OperationOutcome::Returned {
                result: OperationResult::Success { value },
            },
            cleanup: OperationCleanup::Confirmed,
        },
    };
    let reply = returned(reference.clone(), json!(tag("operation-view")));
    let model_stage =
        |term, call, rank| ProbeSpec::stage(term, ToolIdentity::Model(run, tool(call)), rank);
    let request_ref = request.reference().clone();
    let mut contents = vec![surface, request];
    let mut store = |value: ContentBlob| {
        let result = value.reference().clone();
        contents.push(value);
        result
    };
    let mut turn = Turn::new(at);
    for fact in [
        json!({"kind": "step_prepared", "step": step, "request": request_ref, "adjudications": []}),
        json!({"kind": "model_attempt_prepared", "attempt": attempt, "step": step}),
        json!({"kind": "model_attempt_admitted", "attempt": attempt, "upstream": {}}),
    ] {
        turn.push(wire(fact));
    }
    let with_cell = seed.is_multiple_of(3);
    let observed = |index, part| Fact::ModelObserved {
        attempt,
        index,
        continuation: None,
        part,
    };
    for (index, (text_kind, label)) in [
        (TextKind::Text, "model-prose"),
        (TextKind::Thinking, "model-thought"),
    ]
    .into_iter()
    .enumerate()
    {
        let text = tag(label);
        let probe = ProbeSpec {
            internal: text_kind == TextKind::Thinking,
            ..ProbeSpec::new(text.clone())
        };
        turn.observe(
            observed(
                index as u64,
                ModelPart::Text {
                    text_kind,
                    text: text.into(),
                    provider_options: None,
                },
            ),
            probe,
        );
    }
    let calls = if with_cell {
        &["operation", "cell"][..]
    } else {
        &["operation"][..]
    };
    for (index, id) in calls.iter().enumerate() {
        let part = wire(json!({"kind": "tool_call", "call": {
            "id": id, "name": id, "input": {"kind": "json", "data": {}}, "provider_executed": false
        }}));
        turn.push(observed(index as u64 + 2, part));
    }
    turn.push(wire(
        json!({"kind": "model_closed", "attempt": attempt, "outcome": "success",
        "usage": {}, "protocol": {}}),
    ));
    turn.push(Fact::ModelCleanupObserved {
        attempt,
        cleanup: OperationCleanup::Confirmed,
    });
    for call in calls {
        let key = tool(call);
        turn.push(wire(
            json!({"kind": "tool_decided", "tool": key, "decision": {
                "kind": "approved", "input": input, "resources": [],
                "display": ToolDisplay::default(), "semantics": "parallel"
            }}),
        ));
        turn.push(Fact::ToolAdmitted { tool: key });
    }
    turn.push(Fact::ToolOriginalBound {
        tool: tool("operation"),
        reference: reference.clone(),
    });
    let operation_observed = |receipt| Fact::OperationObserved {
        tool: tool("operation"),
        reply: inline_reply(OperationReply {
            reference: reference.clone(),
            receipt,
        }),
    };
    turn.observe(
        operation_observed(Receipt::Recorded {
            outcome: OperationOutcome::Unresolved,
            cleanup: OperationCleanup::Unconfirmed,
        }),
        ProbeSpec::internal("unresolved", false),
    );
    turn.observe(
        operation_observed(reply.receipt.clone()),
        model_stage(tag("operation-view"), "operation", 1),
    );
    let ret = |output, projection| {
        blob(&ToolReturn {
            schema_version: SCHEMA_VERSION,
            artifacts: vec![],
            body: StoredToolResult::Inline(Box::new(ReturnedToolResult {
                output,
                projection,
                is_error: false,
                loaded_tools: Default::default(),
                display_budget_chars: None,
            })),
        })
    };
    let projection = match seed % 3 {
        0 => DurableToolProjection::Text {
            text: tag("host-view"),
        },
        1 => DurableToolProjection::Json {
            value: serde_json::to_value(&reply).unwrap(),
        },
        _ => DurableToolProjection::Json {
            value: json!({"reference":"order","receipt":tag("business-view")}),
        },
    };
    let host = store(ret(
        ToolOutput::Operation(Box::new(reply.clone())),
        projection,
    ));
    let accepted = if seed.is_multiple_of(3) {
        AcceptedToolResult::Operation {
            reply: reply.clone(),
            result: None,
        }
    } else {
        AcceptedToolResult::Host {
            result: host.clone(),
        }
    };
    let mut cell_evidence = Vec::new();
    let mut completed = None;
    if with_cell {
        let owner = CellOwner::Agent {
            link: AgentStepLink { run, step, attempt },
            call: "cell".into(),
        };
        let cell = owner.cell_id().unwrap();
        let cell_fact = |event| Fact::Cell { event };
        turn.push(cell_fact(CellEvent::Started {
            cell,
            owner,
            source: input.clone(),
        }));
        cell_evidence.push(turn.observe(
            cell_fact(CellEvent::VmBound {
                cell,
                binding: CellVmBinding {
                    runtime: "vm_bound".into(),
                    version: 1,
                    descriptor: input.clone(),
                },
            }),
            ProbeSpec::internal("vm_bound", false),
        ));
        for rejected in [true, false] {
            let operation = Uuid::new_v4();
            turn.push(cell_fact(wire(
                json!({"kind":"child_prepared", "cell": cell,
                    "operation": operation, "name": "Read", "semantics": "parallel",
                    "input": input, "resources": []
                }),
            )));
            if rejected {
                cell_evidence.push(turn.observe(
                    cell_fact(CellEvent::ChildRejected {
                        cell,
                        operation,
                        reason: RejectionKind::PolicyDenied,
                        diagnostic: "child-rejected-probe".into(),
                    }),
                    ProbeSpec::new("child-rejected-probe"),
                ));
            } else {
                let reference = recovery(operation);
                turn.push(cell_fact(CellEvent::ChildAdmitted { cell, operation }));
                turn.push(cell_fact(CellEvent::ChildBound {
                    cell,
                    operation,
                    reference: reference.clone(),
                }));
                turn.observe(
                    cell_fact(CellEvent::ChildObserved {
                        cell,
                        operation,
                        reply: inline_reply(returned(reference, json!("child-observed-probe"))),
                    }),
                    ProbeSpec::new("child-observed-probe"),
                );
            }
        }
        let text = "cell-completed-probe".to_owned();
        let result = store(blob(&CellObservation::Completed {
            cell_id: cell,
            content: vec![CellOutput::Text { text: text.clone() }],
            result: Value::Null,
        }));
        let completed_id = turn.observe(
            cell_fact(CellEvent::Completed {
                cell,
                result: result.clone(),
                publication: SessionPublication {
                    values: Default::default(),
                    loaded_tools: None,
                },
            }),
            ProbeSpec {
                transcript: false,
                ..ProbeSpec::new(text.clone())
            },
        );
        turn.push(cell_fact(CellEvent::ResultAccepted { cell }));
        let result = store(ret(
            ToolOutput::Cell(Box::new(CellReply {
                cell,
                state: CellReplyState::Completed { result },
                observation: Value::Null,
            })),
            DurableToolProjection::Text { text: text.clone() },
        ));
        let returned = turn.observe(
            Fact::LocalToolReturned {
                tool: tool("cell"),
                result: result.clone(),
                is_error: false,
                settlement: ToolSettlement::Returned,
                cell_observation: None,
            },
            model_stage(text.clone(), "cell", 2),
        );
        let accepted = turn.observe(
            Fact::ToolResultAccepted {
                tool: tool("cell"),
                result: store(blob(&AcceptedToolResult::Local { result })),
                outcome: AcceptedResult::Succeeded,
            },
            model_stage(text, "cell", 3),
        );
        turn.cover(completed_id, returned);
        turn.cover(returned, accepted);
        completed = Some(completed_id);
    }
    let host_label = ["host-view", "operation-view", "business-view"][(seed % 3) as usize];
    let host_return = turn.observe(
        Fact::HostToolResultRecorded {
            tool: tool("operation"),
            reference,
            result: host,
            is_error: false,
        },
        model_stage(tag(host_label), "operation", 2),
    );
    let mut accepted_probe = model_stage(
        tag(if seed % 3 == 2 {
            "business-view"
        } else {
            "operation-view"
        }),
        "operation",
        3,
    );
    accepted_probe.receipt_term = (seed % 3 == 2).then(|| tag("operation-view"));
    let accepted_id = turn.observe(
        Fact::ToolResultAccepted {
            tool: tool("operation"),
            result: store(blob(&accepted)),
            outcome: AcceptedResult::Succeeded,
        },
        accepted_probe,
    );
    cell_evidence.push(accepted_id);
    Corpus {
        turn,
        contents,
        receipt: serde_json::to_value(&reply).unwrap(),
        evidenced: cell_evidence,
        host_return,
        completed,
    }
}
