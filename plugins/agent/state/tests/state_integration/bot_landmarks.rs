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

use crate::recall_corpus::{Turn, blob, step_spec};
use maka_agent_facts::{
    accounting::Outcome,
    composition::CompositionSurface,
    durable::{
        BackendSpec, Budget, Fact, ModelAttemptId, RunId, RunOrigin, RunOwner, RunSpec,
        SCHEMA_VERSION, StepId, Terminal, Trigger, UnixMillis,
    },
    execution::{CollaborationMode, ModelBinding},
    history::HistoryRowAddress,
    input::{DeliveredMessage, MessageInput, RunInput},
    language::Language,
    message::{MessageDisposition, MessageOrigin, Placement, RootSourceMessage},
    model::ModelUsage,
};
use maka_agent_state::{
    Admission, Change, ContentBlob, DriverClaim, DriverDomain, Head, Store,
    session_history::{
        SessionHistory,
        source_tree::{RunRows, SourceTree, TranscriptFilter},
    },
};
use maka_event_log::{
    RootStore,
    root::{RootNamespaces, RootOwner},
};
use maka_plugin_core::operation::OperationCleanup;
use serde_json::json;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct BotLandmarkFixture {
    _temp: tempfile::TempDir,
    root: Arc<RootStore>,
    store: Store,
    owner: RunOwner,
    empty: ContentBlob,
}

impl BotLandmarkFixture {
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

    async fn create_session(&self, id: &str, at_ms: u64) {
        self.root
            .create_session(
                id,
                &format!("fp-{id}"),
                &json!({ "title": id, "labels": [], "pinned": false }),
                at_ms,
            )
            .await
            .unwrap();
    }

    fn history(&self, session: &str) -> SessionHistory {
        SessionHistory::new(
            self.root.data_writer().unwrap(),
            self.owner.clone(),
            session.into(),
        )
    }

    async fn admit_turn(
        &self,
        session: &str,
        turn_id: &str,
        prompt: &str,
        origin: Option<MessageOrigin>,
        disposition: MessageDisposition,
        at_ms: u64,
    ) -> (RunId, Head, DriverClaim) {
        let input_text = MessageInput::from(prompt.to_string());
        let msg = RootSourceMessage {
            message: DeliveredMessage {
                message_id: format!("m-{}", Uuid::new_v4()),
                submitted_content_digest: input_text.content_digest().unwrap(),
                content: input_text.clone(),
                origin,
            },
            unprepared_content: input_text,
            submitted_placement: Placement::CurrentTurn,
            disposition,
            submitted_intent: None,
            from_channel: false,
        };
        let input = ContentBlob::json(&RunInput::Message {
            content: msg.message.content.clone(),
            request_fingerprint: None,
            source_messages: vec![msg],
        })
        .unwrap();
        let blob = self.empty.reference().clone();
        let spec = RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: session.into(),
            owner: self.owner.clone(),
            turn_id: turn_id.into(),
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
            backend: BackendSpec::Model {
                binding: ModelBinding {
                    host_root_id: None,
                    connection_id: "conn-1".into(),
                    connection_slug: "fixture".into(),
                    model: "fixture".into(),
                },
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
            input: input.reference().clone(),
            budget: Budget {
                tokens: None,
                retries: 2,
                deadline: None,
            },
            budget_basis: None,
        };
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

    async fn append_turn(
        &self,
        session: &str,
        turn_id: &str,
        prompt: &str,
        origin: Option<MessageOrigin>,
        at_ms: u64,
    ) {
        let (_, head, claim) = self
            .admit_turn(
                session,
                turn_id,
                prompt,
                origin,
                MessageDisposition::Steering,
                at_ms,
            )
            .await;
        self.store
            .append(
                &claim,
                head,
                vec![Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis((at_ms + 50) as i64),
                )],
                Vec::new(),
            )
            .await
            .unwrap();
    }

    async fn append_silent_model_turn(
        &self,
        session: &str,
        turn_id: &str,
        prompt: &str,
        origin: Option<MessageOrigin>,
        at_ms: u64,
    ) -> RunId {
        let (run, head, claim) = self
            .admit_turn(
                session,
                turn_id,
                prompt,
                origin,
                MessageDisposition::TurnStarted,
                at_ms,
            )
            .await;
        let step = StepId::new();
        let attempt = ModelAttemptId::new();
        let surface = blob(&CompositionSurface {
            system_prompt: None,
            tools: vec![],
            sources: vec![],
        });
        let request = blob(&step_spec(
            step,
            surface.reference().clone(),
            self.empty.reference().clone(),
        ));
        let mut turn = Turn::new(at_ms);
        turn.push(Fact::StepPrepared {
            step,
            request: request.reference().clone(),
            adjudications: vec![],
        });
        turn.push(Fact::ModelAttemptPrepared { attempt, step });
        turn.push(Fact::ModelAttemptAdmitted {
            attempt,
            upstream: json!({}),
        });
        turn.push(Fact::ModelClosed {
            attempt,
            outcome: Outcome::Success,
            diagnostic: None,
            usage: ModelUsage::default(),
            protocol: json!({}),
        });
        turn.push(Fact::ModelCleanupObserved {
            attempt,
            cleanup: OperationCleanup::Confirmed,
        });
        turn.push(Fact::RunTerminated {
            terminal: Terminal::Completed,
            diagnostic: None,
        });
        self.store
            .append(&claim, head, turn.changes, vec![surface, request])
            .await
            .unwrap();
        run
    }
}

#[tokio::test]
async fn discovery_openings_fold_as_activity_without_becoming_human_input_or_worker_reports() {
    let fx = BotLandmarkFixture::open().await;
    let session = "s_discovery";
    fx.create_session(session, 1_000).await;
    let opening = MessageOrigin::Discovery {
        task_id: "task-1".into(),
        title: "Check releases".into(),
    };
    let report = MessageOrigin::DiscoveryReport {
        session_id: "worker-1".into(),
    };
    let discovery = fx
        .append_silent_model_turn(
            session,
            "opening",
            "Scheduled instructions",
            Some(opening.clone()),
            2_000,
        )
        .await;
    let worker = fx
        .append_silent_model_turn(session, "report", "Findings", Some(report.clone()), 3_000)
        .await;
    let human = fx
        .append_silent_model_turn(session, "human", "Check releases", None, 4_000)
        .await;

    let history = fx.history(session);
    let tree = SourceTree::live(&history, &history.capture().await.unwrap())
        .await
        .unwrap();
    let stop = CancellationToken::new();
    let ordinary = tree.landmarks(64, &[], stop.clone()).await.unwrap();
    assert_eq!(ordinary.len(), 1);
    assert_eq!(ordinary[0].turn_id.as_deref(), Some("human"));
    assert_eq!(ordinary[0].label, "Check releases");
    let all = tree
        .landmarks(64, &["opening", "report"], stop)
        .await
        .unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].origin, Some(opening));
    assert_eq!(all[1].origin, Some(report));
    assert!(all[0].label.is_empty() && all[1].label.is_empty());
    assert_eq!(all[2].position, ordinary[0].position);

    let source = tree.source_for_path(&[], None).await.unwrap();
    for (run, turn, landmark, reported_worker) in [
        (discovery, "opening", &all[0], None),
        (worker, "report", &all[1], Some("worker-1")),
    ] {
        let work = source
            .completed_work(run, turn, true, false)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(work.messages, 1);
        assert_eq!(work.reported_worker.as_deref(), reported_worker);
        let group = work.group.expect("activity anchors the folded summary");
        assert_eq!(
            group.first_message_order,
            Some((group.first_sequence, group.first_ordinal))
        );
        assert_eq!(
            landmark.position,
            HistoryRowAddress::Live {
                sequence: group.first_sequence,
                fact: group.first_fact,
                item_index: group.first_ordinal,
            }
        );
    }
    assert!(
        source
            .completed_work(human, "human", true, false)
            .await
            .unwrap()
            .is_none()
    );

    for (run, landmark, visible) in [
        (discovery, &all[0], false),
        (worker, &all[1], false),
        (human, &all[2], true),
    ] {
        let folded = RunRows::Folded {
            run,
            attempt: source.final_attempt(run).await.unwrap(),
            anchor_step: None,
        };
        let rows = tree
            .transcript_positions(None, false, false, 64, Some(folded), TranscriptFilter::Chat)
            .await
            .unwrap();
        assert_eq!(
            rows.iter().any(|row| row.address == landmark.position),
            visible,
            "{:?}",
            landmark.turn_id
        );
    }
}

#[tokio::test]
async fn live_landmarks_with_extra_turns_includes_bot_reports_without_exposing_host_prompts() {
    let fx = BotLandmarkFixture::open().await;
    let session = "s_bot_landmarks";
    fx.create_session(session, 1_000).await;

    fx.append_turn(
        session,
        "t-1-human",
        "Start background research",
        None,
        2_000,
    )
    .await;
    fx.append_turn(
        session,
        "t-2-silent",
        "[Host internal] silent completion wake-up",
        Some(MessageOrigin::SessionCompletion {
            session_id: "s_worker_silent".into(),
            message_id: "m_silent".into(),
        }),
        3_000,
    )
    .await;
    fx.append_turn(
        session,
        "t-3-async",
        "[Host internal] worker finished report prompt",
        Some(MessageOrigin::SessionCompletion {
            session_id: "s_worker_report".into(),
            message_id: "m_report".into(),
        }),
        4_000,
    )
    .await;
    fx.append_turn(
        session,
        "t-4-automation",
        "[Host internal] scheduled morning digest trigger",
        Some(MessageOrigin::Automation {
            automation_id: "auto_1".into(),
            title: "Morning Digest".into(),
        }),
        5_000,
    )
    .await;
    fx.append_turn(session, "t-5-human", "Thanks, looks great", None, 6_000)
        .await;

    let history = fx.history(session);
    let stop = CancellationToken::new();
    let cut = history.capture().await.unwrap();
    let tree = SourceTree::live(&history, &cut).await.unwrap();

    // Ordinary landmarks (no extra turns) remain human-only.
    let ordinary = tree.landmarks(64, &[], stop.clone()).await.unwrap();
    let ordinary_ids: Vec<&str> = ordinary
        .iter()
        .filter_map(|item| item.turn_id.as_deref())
        .collect();
    assert_eq!(ordinary_ids, vec!["t-1-human", "t-5-human"]);

    // Bot landmarks include visible SendUser extra turns (with human turn deduplicated),
    // exclude silent wake-up turns, preserve chronological order, and blank out raw origin labels.
    let extra = [
        "t-1-human",
        "t-3-async",
        "t-4-automation",
        "t-missing-off-history",
    ];
    let bot_landmarks = tree.landmarks(64, &extra, stop).await.unwrap();
    let bot_ids: Vec<&str> = bot_landmarks
        .iter()
        .filter_map(|item| item.turn_id.as_deref())
        .collect();
    assert_eq!(
        bot_ids,
        vec!["t-1-human", "t-3-async", "t-4-automation", "t-5-human"]
    );

    assert_eq!(bot_landmarks[0].origin, None);
    assert_eq!(bot_landmarks[0].label, "Start background research");
    assert!(bot_landmarks[1].origin.is_some());
    assert_eq!(
        bot_landmarks[1].label, "",
        "non-human landmark must never expose raw wake-up prompt text"
    );
    assert!(bot_landmarks[2].origin.is_some());
    assert_eq!(
        bot_landmarks[2].label, "",
        "automation landmark must never expose raw wake-up prompt text"
    );
    assert_eq!(bot_landmarks[3].origin, None);
    assert_eq!(bot_landmarks[3].label, "Thanks, looks great");
}
