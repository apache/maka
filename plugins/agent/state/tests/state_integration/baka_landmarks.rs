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

use crate::recall_corpus::{Fixture, Turn, blob, step_spec};
use maka_agent_facts::{
    accounting::Outcome,
    composition::CompositionSurface,
    durable::{Fact, ModelAttemptId, RunId, StepId, Terminal, UnixMillis},
    input::{DeliveredMessage, MessageInput, RunInput},
    message::{MessageDisposition, MessageOrigin, Placement, RootSourceMessage},
    model::ModelUsage,
};
use maka_agent_state::{
    Admission, Change, ContentBlob, DriverClaim, Head,
    session_history::{
        SessionHistory,
        source_tree::{RunRows, SourceTree, TranscriptFilter},
    },
};
use maka_plugin_core::operation::OperationCleanup;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct BakaLandmarkFixture(Fixture);

impl BakaLandmarkFixture {
    async fn open() -> Self {
        Self(Fixture::open().await)
    }

    async fn create_session(&self, id: &str, at_ms: u64) {
        self.0
            .root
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
            self.0.root.data_writer().unwrap(),
            self.0.owner.clone(),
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
        let run = RunId::new();
        let spec = self.0.spec(session, turn_id, input.reference().clone());
        let head = self
            .0
            .store
            .admit(Admission::with_identity(
                run,
                spec,
                UnixMillis(at_ms as i64),
                vec![input, self.0.empty.clone()],
            ))
            .await
            .unwrap()
            .head;
        let claim = self.0.store.claim(run).await.unwrap();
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
        self.0
            .store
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
        let (step, attempt) = (StepId::new(), ModelAttemptId::new());
        let surface = blob(&CompositionSurface {
            system_prompt: None,
            tools: vec![],
            sources: vec![],
        });
        let request = blob(&step_spec(
            step,
            surface.reference().clone(),
            self.0.empty.reference().clone(),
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
        self.0
            .store
            .append(&claim, head, turn.changes, vec![surface, request])
            .await
            .unwrap();
        run
    }
}

#[tokio::test]
async fn discovery_openings_fold_as_activity_without_becoming_human_input_or_worker_reports() {
    let fx = BakaLandmarkFixture::open().await;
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
    let tree = SourceTree::live(&history, &history.capture().await.unwrap(), None)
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
            .expect("activity turn should produce completed work summary");
        assert_eq!(work.messages, 1);
        assert_eq!(work.reported_worker.as_deref(), reported_worker);
        let group = work.group.expect("activity anchors the folded summary");
        let attempt = source.final_attempt(run).await.unwrap();
        for (anchor_step, visible) in [
            (None, false),
            (Some((group.first_sequence, group.first_ordinal)), true),
        ] {
            let folded = RunRows::Folded {
                run,
                attempt,
                anchor_step,
            };
            let rows = tree
                .transcript_positions(None, false, false, 64, Some(folded), TranscriptFilter::Chat)
                .await
                .unwrap();
            assert_eq!(
                rows.iter().any(|row| row.address == landmark.position),
                visible,
                "{turn} anchor_step={anchor_step:?}"
            );
        }
    }
    assert!(
        source
            .completed_work(human, "human", true, false)
            .await
            .unwrap()
            .is_none()
    );
    let human_folded = RunRows::Folded {
        run: human,
        attempt: source.final_attempt(human).await.unwrap(),
        anchor_step: None,
    };
    let human_rows = tree
        .transcript_positions(
            None,
            false,
            false,
            64,
            Some(human_folded),
            TranscriptFilter::Chat,
        )
        .await
        .unwrap();
    assert!(human_rows.iter().any(|row| row.address == all[2].position));
}

#[tokio::test]
async fn live_landmarks_with_extra_turns_includes_baka_reports_without_exposing_host_prompts() {
    let fx = BakaLandmarkFixture::open().await;
    let session = "s_baka_landmarks";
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
    let tree = SourceTree::live(&history, &cut, None).await.unwrap();

    // Ordinary landmarks (no extra turns) remain human-only.
    let ordinary = tree.landmarks(64, &[], stop.clone()).await.unwrap();
    let ordinary_ids: Vec<&str> = ordinary
        .iter()
        .filter_map(|item| item.turn_id.as_deref())
        .collect();
    assert_eq!(ordinary_ids, vec!["t-1-human", "t-5-human"]);

    // Baka landmarks include visible SendUser extra turns (with human turn deduplicated),
    // exclude silent wake-up turns, preserve chronological order, and blank out raw origin labels.
    let extra = [
        "t-1-human",
        "t-3-async",
        "t-4-automation",
        "t-missing-off-history",
    ];
    let baka_landmarks = tree.landmarks(64, &extra, stop).await.unwrap();
    let baka_ids: Vec<&str> = baka_landmarks
        .iter()
        .filter_map(|item| item.turn_id.as_deref())
        .collect();
    assert_eq!(
        baka_ids,
        vec!["t-1-human", "t-3-async", "t-4-automation", "t-5-human"]
    );

    assert_eq!(baka_landmarks[0].origin, None);
    assert_eq!(baka_landmarks[0].label, "Start background research");
    assert!(baka_landmarks[1].origin.is_some());
    assert_eq!(
        baka_landmarks[1].label, "",
        "non-human landmark must never expose raw wake-up prompt text"
    );
    assert!(baka_landmarks[2].origin.is_some());
    assert_eq!(
        baka_landmarks[2].label, "",
        "automation landmark must never expose raw wake-up prompt text"
    );
    assert_eq!(baka_landmarks[3].origin, None);
    assert_eq!(baka_landmarks[3].label, "Thanks, looks great");
}
