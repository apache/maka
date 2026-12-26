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
    durable::{
        BackendSpec, Budget, Fact, RunId, RunOrigin, RunOwner, RunSpec, SCHEMA_VERSION, Terminal,
        Trigger, UnixMillis,
    },
    execution::{CollaborationMode, ModelBinding},
    input::{DeliveredMessage, MessageInput, RunInput},
    language::Language,
    message::{MessageDisposition, MessageOrigin, Placement, RootSourceMessage},
};
use maka_agent_state::{
    Admission, Change, ContentBlob, DriverDomain, Store,
    session_history::{SessionHistory, source_tree::SourceTree},
};
use maka_event_log::{
    RootStore,
    root::{RootNamespaces, RootOwner},
};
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

    async fn append_turn(
        &self,
        session: &str,
        turn_id: &str,
        prompt: &str,
        origin: Option<MessageOrigin>,
        at_ms: u64,
    ) {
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
