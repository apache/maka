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
        BackendSpec, Budget, ContentRef, ExecutionIdentity, Fact, ModelAttemptId, RequestSpec,
        RunId, RunOrigin, RunOwner, RunSpec, SCHEMA_VERSION, StepId, Terminal, Trigger, UnixMillis,
    },
    execution::{CollaborationMode, ModelBinding},
    input::{DeliveredMessage, MessageInput, RunInput},
    interaction::{
        InteractionOutcome, InteractionQuestion, InteractionRecord, InteractionRequest,
        QuestionOption,
    },
    language::Language,
    message::{MessageDisposition, Placement, RootSourceMessage},
    model::{ModelPart, TextKind},
};
use maka_agent_state::{
    Admission, Change, ContentBlob, DriverDomain, Store,
    session_catalog::{Filter, Position, SessionCatalog, SideQuestions},
};
use maka_event_log::{
    RootStore,
    root::{RootNamespaces, RootOwner},
    sessions::{CatalogFilter, CatalogScope},
};
use serde_json::json;
use std::sync::Arc;
use tempfile::tempdir;
use uuid::Uuid;

fn test_binding() -> ModelBinding {
    ModelBinding {
        host_root_id: None,
        connection_id: "conn-1".into(),
        connection_slug: "fixture".into(),
        model: "fixture".into(),
    }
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
        required_tool_choice: false,
        required_tool_fallback_of: None,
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
            binding: test_binding(),
            model_id: "fixture".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    }
}

async fn open_test_root(base: &std::path::Path) -> (Arc<RootStore>, Store, RunOwner) {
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
    let run_owner: RunOwner = serde_json::from_value(
        json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
    )
    .unwrap();
    (root, store, run_owner)
}

async fn create_session(
    root: &RootStore,
    id: &str,
    title: &str,
    created_at: u64,
    parent: Option<&str>,
) {
    let mut cfg = json!({
        "title": title,
        "labels": [],
        "pinned": false
    });
    if let Some(parent_id) = parent {
        cfg["parentSessionId"] = json!(parent_id);
    }
    root.create_session(id, &format!("fp-{id}"), &cfg, created_at)
        .await
        .unwrap();
}

fn root_filter() -> Filter {
    Filter {
        base: CatalogFilter {
            roots_only: true,
            archived_only: false,
            include_archived: false,
        },
        activity: maka_agent_state::session_catalog::ActivityFilter::All,
        room: None,
        side: SideQuestions::Hidden,
        exclude_incognito: false,
        grouped_only: false,
        exclude_scheduled: false,
    }
}

#[tokio::test]
async fn catalog_revision_ignores_non_catalog_facts_and_tracks_catalog_transitions() {
    let dir = tempdir().unwrap();
    let (root, store, owner) = open_test_root(dir.path()).await;
    let catalog =
        SessionCatalog::new(root.data_writer().unwrap(), owner.clone(), "s_".into()).unwrap();

    create_session(&root, "s_alpha", "Alpha", 1_000, None).await;
    let rev_empty = catalog
        .revision(CatalogScope::Profile, root_filter())
        .await
        .unwrap();

    let empty = ContentBlob::json(&json!({})).unwrap();
    let input_text = MessageInput::from("hello".to_string());
    let msg = RootSourceMessage {
        message: DeliveredMessage {
            message_id: "m-1".into(),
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
    let spec = RunSpec {
        schema_version: SCHEMA_VERSION,
        session_id: "s_alpha".into(),
        owner: owner.clone(),
        turn_id: Uuid::new_v4().to_string(),
        origin: RunOrigin::Local,
        trigger: Trigger::Message {
            message_id: "m-1".into(),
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
            binding: test_binding(),
            descriptor: empty.reference().clone(),
        },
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
        system_prompt: empty.reference().clone(),
        tool_selection: empty.reference().clone(),
        input: input.reference().clone(),
        budget: Budget {
            tokens: None,
            retries: 1,
            deadline: None,
        },
        budget_basis: None,
    };
    let admitted = store
        .admit(Admission::new(
            spec,
            UnixMillis(2_000),
            vec![empty.clone(), input],
        ))
        .await
        .unwrap();
    let run: RunId = admitted.facts[0].run;
    let head = admitted.head;
    let claim = store.claim(run).await.unwrap();

    let rev_admitted = catalog
        .revision(CatalogScope::Profile, root_filter())
        .await
        .unwrap();
    assert_ne!(
        rev_admitted, rev_empty,
        "run admission must bump catalog revision"
    );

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
        empty.reference().clone(),
    ))
    .unwrap();
    let attempt = ModelAttemptId::new();
    let head = store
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
                    UnixMillis(2_100),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared { attempt, step },
                    UnixMillis(2_120),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt,
                        upstream: json!({}),
                    },
                    UnixMillis(2_150),
                ),
                Change::new(Fact::BudgetCharged { tokens: 42 }, UnixMillis(2_200)),
            ],
            vec![surface, req],
        )
        .await
        .unwrap()
        .head;
    let rev_after_non_catalog = catalog
        .revision(CatalogScope::Profile, root_filter())
        .await
        .unwrap();
    assert_eq!(
        rev_after_non_catalog, rev_admitted,
        "non-catalog facts must not bump catalog revision"
    );
    let struct_before_text = catalog
        .structure_revision(CatalogScope::Profile, root_filter())
        .await
        .unwrap();

    let head = store
        .append(
            &claim,
            head,
            vec![Change::new(
                Fact::ModelObserved {
                    attempt,
                    index: 0,
                    continuation: None,
                    part: ModelPart::Text {
                        text_kind: TextKind::Text,
                        text: "done".into(),
                        provider_options: None,
                    },
                },
                UnixMillis(2_300),
            )],
            vec![],
        )
        .await
        .unwrap()
        .head;
    let rev_after_text = catalog
        .revision(CatalogScope::Profile, root_filter())
        .await
        .unwrap();
    let struct_after_text = catalog
        .structure_revision(CatalogScope::Profile, root_filter())
        .await
        .unwrap();
    assert_ne!(
        rev_after_text, rev_after_non_catalog,
        "catalog message insert must bump full catalog revision"
    );
    assert_eq!(
        struct_after_text, struct_before_text,
        "streaming text delta must not bump catalog structure revision"
    );

    let interaction_id = Uuid::new_v4().to_string();
    let record = InteractionRecord {
        execution: ExecutionIdentity {
            session_id: "s_alpha".into(),
            turn_id: Uuid::new_v4().to_string(),
            run_id: run,
        },
        request_id: interaction_id.clone(),
        created_at: 2_310,
        request: InteractionRequest::Question {
            tool_use_id: "tool-q1".into(),
            questions: vec![InteractionQuestion {
                question: "Proceed?".into(),
                options: vec![
                    QuestionOption {
                        label: "Yes".into(),
                        description: None,
                    },
                    QuestionOption {
                        label: "No".into(),
                        description: None,
                    },
                ],
            }],
        },
        outcome: None,
    };
    store
        .interactions()
        .establish(&claim, head, record, None, vec![])
        .await
        .unwrap();
    let rev_after_pending = catalog
        .revision(CatalogScope::Profile, root_filter())
        .await
        .unwrap();
    assert_ne!(
        rev_after_pending, rev_after_text,
        "pending interaction must bump catalog revision"
    );
    let page_pending = catalog
        .page(
            CatalogScope::Profile,
            None,
            Position::Start,
            root_filter(),
            10,
        )
        .await
        .unwrap();
    assert_eq!(page_pending.pending_session_count, 1);

    store
        .interactions()
        .commit_outcome(
            "s_alpha",
            &interaction_id,
            InteractionOutcome::QuestionAnswer {
                answers: vec![Some("Yes".into())],
                committed_at: 2_320,
            },
        )
        .await
        .unwrap();
    let rev_after_resolved = catalog
        .revision(CatalogScope::Profile, root_filter())
        .await
        .unwrap();
    assert_ne!(
        rev_after_resolved, rev_after_pending,
        "resolving pending interaction must bump catalog revision"
    );
    let page_resolved = catalog
        .page(
            CatalogScope::Profile,
            None,
            Position::Start,
            root_filter(),
            10,
        )
        .await
        .unwrap();
    assert_eq!(page_resolved.pending_session_count, 0);

    let head = store
        .append(
            &claim,
            head,
            vec![
                Change::new(
                    Fact::ModelClosed {
                        attempt,
                        outcome: maka_agent_facts::accounting::Outcome::Success,
                        diagnostic: None,
                        usage: maka_agent_facts::model::ModelUsage::default(),
                        protocol: json!({}),
                    },
                    UnixMillis(2_350),
                ),
                Change::new(
                    Fact::ModelCleanupObserved {
                        attempt,
                        cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                    },
                    UnixMillis(2_380),
                ),
            ],
            vec![],
        )
        .await
        .unwrap()
        .head;
    let rev_after_close = catalog
        .revision(CatalogScope::Profile, root_filter())
        .await
        .unwrap();
    assert_eq!(
        rev_after_close, rev_after_resolved,
        "attempt close/cleanup must not bump catalog revision"
    );

    let _ = store
        .append(
            &claim,
            head,
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis(2_400),
            )],
            vec![],
        )
        .await
        .unwrap();
    let rev_after_term = catalog
        .revision(CatalogScope::Profile, root_filter())
        .await
        .unwrap();
    assert_ne!(
        rev_after_term, rev_after_close,
        "run termination must bump catalog revision"
    );
}

#[tokio::test]
async fn catalog_pagination_cursors_and_pending_count_match_exact_boundaries() {
    let dir = tempdir().unwrap();
    let (root, _store, owner) = open_test_root(dir.path()).await;
    let catalog = SessionCatalog::new(root.data_writer().unwrap(), owner, "s_".into()).unwrap();

    for (idx, id) in ["s_1", "s_2", "s_3", "s_4", "s_5"].iter().enumerate() {
        create_session(&root, id, id, 1_000 + (idx as u64) * 100, None).await;
    }
    create_session(&root, "s_child", "child", 2_000, Some("s_5")).await;

    let p1 = catalog
        .page(
            CatalogScope::Profile,
            None,
            Position::Start,
            root_filter(),
            2,
        )
        .await
        .unwrap();
    assert_eq!(
        p1.sessions
            .iter()
            .map(|r| r.metadata.id.as_str())
            .collect::<Vec<_>>(),
        vec!["s_5", "s_4"]
    );
    assert_eq!(p1.previous_cursor, None);
    assert_eq!(p1.next_cursor.as_deref(), Some("s_4"));
    assert_eq!(p1.pending_session_count, 0);

    let p2 = catalog
        .page(
            CatalogScope::Profile,
            Some(p1.revision.clone()),
            Position::After("s_4".into()),
            root_filter(),
            2,
        )
        .await
        .unwrap();
    assert_eq!(
        p2.sessions
            .iter()
            .map(|r| r.metadata.id.as_str())
            .collect::<Vec<_>>(),
        vec!["s_3", "s_2"]
    );
    assert_eq!(p2.previous_cursor.as_deref(), Some("s_3"));
    assert_eq!(p2.next_cursor.as_deref(), Some("s_2"));

    let p3 = catalog
        .page(
            CatalogScope::Profile,
            Some(p1.revision.clone()),
            Position::After("s_2".into()),
            root_filter(),
            2,
        )
        .await
        .unwrap();
    assert_eq!(
        p3.sessions
            .iter()
            .map(|r| r.metadata.id.as_str())
            .collect::<Vec<_>>(),
        vec!["s_1"]
    );
    assert_eq!(p3.previous_cursor.as_deref(), Some("s_1"));
    assert_eq!(p3.next_cursor, None);

    let prev = catalog
        .page(
            CatalogScope::Profile,
            Some(p1.revision.clone()),
            Position::Before("s_2".into()),
            root_filter(),
            2,
        )
        .await
        .unwrap();
    assert_eq!(
        prev.sessions
            .iter()
            .map(|r| r.metadata.id.as_str())
            .collect::<Vec<_>>(),
        vec!["s_4", "s_3"]
    );
    assert_eq!(prev.previous_cursor.as_deref(), Some("s_4"));
    assert_eq!(prev.next_cursor.as_deref(), Some("s_3"));

    let prev_edge = catalog
        .page(
            CatalogScope::Profile,
            Some(p1.revision.clone()),
            Position::Before("s_4".into()),
            root_filter(),
            2,
        )
        .await
        .unwrap();
    assert_eq!(
        prev_edge
            .sessions
            .iter()
            .map(|r| r.metadata.id.as_str())
            .collect::<Vec<_>>(),
        vec!["s_5"]
    );
    assert_eq!(prev_edge.previous_cursor, None);
    assert_eq!(prev_edge.next_cursor.as_deref(), Some("s_5"));

    let at_mid = catalog
        .page(
            CatalogScope::Profile,
            None,
            Position::At("s_3".into()),
            root_filter(),
            2,
        )
        .await
        .unwrap();
    assert_eq!(
        at_mid
            .sessions
            .iter()
            .map(|r| r.metadata.id.as_str())
            .collect::<Vec<_>>(),
        vec!["s_3", "s_2"]
    );
    assert_eq!(at_mid.previous_cursor.as_deref(), Some("s_3"));
    assert_eq!(at_mid.next_cursor.as_deref(), Some("s_2"));

    let at_start = catalog
        .page(
            CatalogScope::Profile,
            None,
            Position::At("s_5".into()),
            root_filter(),
            5,
        )
        .await
        .unwrap();
    assert_eq!(at_start.sessions.len(), 5);
    assert_eq!(at_start.previous_cursor, None);
    assert_eq!(at_start.next_cursor, None);

    // Missing/filtered cursor falls back to start (After) or end (Before) cleanly.
    let after_missing = catalog
        .page(
            CatalogScope::Profile,
            Some(p1.revision.clone()),
            Position::After("s_missing".into()),
            root_filter(),
            2,
        )
        .await
        .unwrap();
    assert_eq!(
        after_missing
            .sessions
            .iter()
            .map(|r| r.metadata.id.as_str())
            .collect::<Vec<_>>(),
        vec!["s_5", "s_4"]
    );
    assert_eq!(after_missing.previous_cursor, None);
    assert_eq!(after_missing.next_cursor.as_deref(), Some("s_4"));

    let before_missing = catalog
        .page(
            CatalogScope::Profile,
            Some(p1.revision.clone()),
            Position::Before("s_missing".into()),
            root_filter(),
            2,
        )
        .await
        .unwrap();
    assert_eq!(
        before_missing
            .sessions
            .iter()
            .map(|r| r.metadata.id.as_str())
            .collect::<Vec<_>>(),
        vec!["s_2", "s_1"]
    );
    assert_eq!(before_missing.previous_cursor.as_deref(), Some("s_2"));
    assert_eq!(before_missing.next_cursor, None);
}

async fn establish_pending_interactions(
    store: &Store,
    owner: &RunOwner,
    session_id: &str,
    request_ids: &[&str],
    now: u64,
) {
    let empty = ContentBlob::json(&json!({})).unwrap();
    let input_text = MessageInput::from("pending check".to_string());
    let msg = RootSourceMessage {
        message: DeliveredMessage {
            message_id: format!("m-{session_id}-{now}"),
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
    let spec = RunSpec {
        schema_version: SCHEMA_VERSION,
        session_id: session_id.into(),
        owner: owner.clone(),
        turn_id: Uuid::new_v4().to_string(),
        origin: RunOrigin::Local,
        trigger: Trigger::Message {
            message_id: format!("m-{session_id}-{now}"),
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
            binding: test_binding(),
            descriptor: empty.reference().clone(),
        },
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
        system_prompt: empty.reference().clone(),
        tool_selection: empty.reference().clone(),
        input: input.reference().clone(),
        budget: Budget {
            tokens: None,
            retries: 1,
            deadline: None,
        },
        budget_basis: None,
    };
    let admitted = store
        .admit(Admission::new(
            spec,
            UnixMillis(now as i64),
            vec![empty, input],
        ))
        .await
        .unwrap();
    let run = admitted.facts[0].run;
    let head = admitted.head;
    let claim = store.claim(run).await.unwrap();
    for (idx, req_id) in request_ids.iter().enumerate() {
        let record = InteractionRecord {
            execution: ExecutionIdentity {
                session_id: session_id.into(),
                turn_id: Uuid::new_v4().to_string(),
                run_id: run,
            },
            request_id: (*req_id).into(),
            created_at: now + 10 + idx as u64,
            request: InteractionRequest::Question {
                tool_use_id: format!("tool-{req_id}"),
                questions: vec![InteractionQuestion {
                    question: "Proceed?".into(),
                    options: vec![
                        QuestionOption {
                            label: "Yes".into(),
                            description: None,
                        },
                        QuestionOption {
                            label: "No".into(),
                            description: None,
                        },
                    ],
                }],
            },
            outcome: None,
        };
        store
            .interactions()
            .establish(&claim, head, record, None, vec![])
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn room_home_hides_only_bound_unpinned_agents_and_surfaces_pending_questions() {
    use maka_agent_facts::room::RoomParticipantActivity;
    use maka_agent_state::{
        room::RoomStore,
        session_catalog::{ActivityFilter, HomeRoom},
    };

    let dir = tempdir().unwrap();
    let (root, store, owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let catalog = SessionCatalog::new(data.clone(), owner.clone(), "s_".into()).unwrap();
    let rooms = RoomStore::new(data.clone(), owner.clone());
    let conversations = Filter {
        room: Some(false),
        ..root_filter()
    };
    create_session(&root, "s_room", "Team", 100, None).await;
    data.write(rooms.create_statement("s_room".into()))
        .await
        .unwrap();
    create_session(&root, "s_existing", "Existing", 110, None).await;
    for (id, pinned) in [("s_created", false), ("s_pinned", true)] {
        let cfg = json!({
            "title": id, "pinned": pinned,
            "homeRoom": {"kind":"local", "roomSessionId":"s_room"}
        });
        root.create_session(id, id, &cfg, 120).await.unwrap();
    }
    assert_eq!(
        profile_ids(&catalog, conversations.clone()).await,
        ["s_pinned", "s_created", "s_existing"]
    );
    data.write(rooms.add_members_statement(
        "s_room".into(),
        vec!["s_created".into(), "s_existing".into(), "s_pinned".into()],
        UnixMillis(130),
    ))
    .await
    .unwrap();
    assert_eq!(
        profile_ids(&catalog, conversations.clone()).await,
        ["s_pinned", "s_existing"]
    );
    let search = CatalogScope::Owned {
        id_prefix: "s_".into(),
        selection: maka_event_log::sessions::CatalogSelection::All,
        title_query: "created".into(),
    };
    let found = catalog
        .page(search, None, Position::Start, conversations.clone(), 1)
        .await
        .unwrap();
    assert_eq!(found.sessions[0].metadata.id, "s_created");
    let expected = Some(HomeRoom {
        session_id: "s_room".into(),
        title: "Team".into(),
    });
    assert_eq!(found.sessions[0].home_room, expected);
    let metadata = catalog
        .metadata_batch(vec!["s_created".into()])
        .await
        .unwrap();
    assert_eq!(metadata[0].home_room, expected);

    establish_pending_interactions(&store, &owner, "s_created", &["question"], 200).await;
    let page = catalog
        .page(
            CatalogScope::Profile,
            None,
            Position::Start,
            conversations.clone(),
            10,
        )
        .await
        .unwrap();
    assert_eq!(page.pending_session_count, 1);
    assert_eq!(page.sessions.len(), 2);
    let needs = Filter {
        activity: ActivityFilter::NeedsYou,
        ..conversations.clone()
    };
    assert_only_needs_you(&catalog, needs, "s_created").await;
    let room = catalog.record("s_room").await.unwrap().unwrap();
    assert_eq!(room.room_activity, RoomParticipantActivity::Waiting);
    assert_eq!(room.room_agents, Some(3));
    root.set_session_archived::<serde_json::Value>("s_room", true, 300)
        .await
        .unwrap();
    assert_eq!(
        profile_ids(&catalog, conversations).await,
        ["s_pinned", "s_created", "s_existing"]
    );
    assert_eq!(
        catalog
            .record("s_created")
            .await
            .unwrap()
            .unwrap()
            .home_room,
        None
    );
}

#[tokio::test]
async fn joined_home_tracks_activity_and_revocation_restores_the_local_conversation() {
    use maka_agent_facts::room::RoomParticipantActivity;
    use maka_agent_state::{
        room::guest::{ActiveRooms, BeginJoin, Change as GuestChange, Home, Update},
        session_catalog::{ActivityFilter, HomeRoom},
    };

    let dir = tempdir().unwrap();
    let (root, store, owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let catalog = SessionCatalog::new(data.clone(), owner.clone(), "s_".into()).unwrap();
    create_session(&root, "s_existing", "Existing", 100, None).await;
    create_session(&root, "s_guest", "Guest", 110, None).await;
    let join = data
        .write(BeginJoin {
            home: Home {
                peer_id: "peer".into(),
                root_id: "remote".into(),
            },
            invite_id: "invite".into(),
            room_id: "team".into(),
            room_title: "Team".into(),
            home_name: "Host".into(),
            mode: "collaborate".into(),
            routes_json: "{}".into(),
            local_session_id: Some("s_guest".into()),
            human_display_name: "Alice".into(),
            at: 120,
        })
        .await
        .unwrap();
    let update = |change, at| Update {
        membership_id: "seat".into(),
        change,
        at,
    };
    data.write(update(
        GuestChange::Activate {
            new_agent: true,
            join_id: join.join_id,
            routes_json: None,
        },
        130,
    ))
    .await
    .unwrap();
    assert_eq!(profile_ids(&catalog, root_filter()).await, ["s_existing"]);
    let guest = catalog.record("s_guest").await.unwrap().unwrap();
    assert_eq!(
        guest.metadata.configuration["homeRoom"],
        json!({"kind":"joined","membershipId":"seat"})
    );
    assert_eq!(
        guest.home_room,
        Some(HomeRoom {
            session_id: "maka://root/remote/session/team".into(),
            title: "Team".into(),
        })
    );
    let active = || ActiveRooms {
        owner: owner.clone(),
        local_session: None,
    };
    assert!(data.query(active()).await.unwrap()[0].can_archive_agent);
    let second = data
        .write(BeginJoin {
            home: Home {
                peer_id: "peer".into(),
                root_id: "remote".into(),
            },
            invite_id: "invite2".into(),
            room_id: "second".into(),
            room_title: "Other".into(),
            home_name: "Host".into(),
            mode: "collaborate".into(),
            routes_json: "{}".into(),
            local_session_id: Some("s_guest".into()),
            human_display_name: "Alice".into(),
            at: 131,
        })
        .await
        .unwrap();
    data.write(Update {
        membership_id: "second-seat".into(),
        change: GuestChange::Activate {
            new_agent: false,
            join_id: second.join_id,
            routes_json: None,
        },
        at: 132,
    })
    .await
    .unwrap();
    let shared = data.query(active()).await.unwrap();
    assert_eq!(shared.len(), 2);
    assert!(shared.iter().all(|room| !room.can_archive_agent));
    data.write(Update {
        membership_id: "second-seat".into(),
        change: GuestChange::Revoke,
        at: 133,
    })
    .await
    .unwrap();
    assert!(data.query(active()).await.unwrap()[0].can_archive_agent);
    let run = admit_user_message(&store, &owner, "s_guest", "first", 140).await;
    assert_eq!(
        data.query(active()).await.unwrap()[0].activity,
        RoomParticipantActivity::Working
    );
    data.write(update(
        GuestChange::LocalSession(Some("s_existing".into())),
        142,
    ))
    .await
    .unwrap();
    assert_eq!(
        profile_ids(&catalog, root_filter()).await,
        ["s_guest", "s_existing"]
    );
    assert_eq!(
        data.query(active()).await.unwrap()[0].activity,
        RoomParticipantActivity::Idle
    );
    data.write(update(GuestChange::Attach("s_guest".into()), 145))
        .await
        .unwrap();
    assert_eq!(profile_ids(&catalog, root_filter()).await, ["s_existing"]);
    let claim = store.claim(run).await.unwrap();
    let head = maka_agent_state::Head::from(&store.frontier(run).await.unwrap());
    let failed = Fact::RunTerminated {
        terminal: Terminal::Failed,
        diagnostic: Some("failed".into()),
    };
    store
        .append(
            &claim,
            head,
            vec![Change::new(failed, UnixMillis(150))],
            vec![],
        )
        .await
        .unwrap();
    drop(claim);
    assert_eq!(
        data.query(active()).await.unwrap()[0].activity,
        RoomParticipantActivity::Waiting
    );
    let needs = Filter {
        activity: ActivityFilter::NeedsYou,
        ..root_filter()
    };
    assert_only_needs_you(&catalog, needs.clone(), "s_guest").await;
    let next = admit_user_message(&store, &owner, "s_guest", "second", 160).await;
    terminate_run(&store, next, 170).await;
    assert_eq!(
        data.query(active()).await.unwrap()[0].activity,
        RoomParticipantActivity::Idle
    );
    assert!(profile_ids(&catalog, needs).await.is_empty());

    let before = catalog
        .structure_revision(CatalogScope::Profile, root_filter())
        .await
        .unwrap();
    let changes = store.subscribe().unwrap();
    data.write(update(GuestChange::Revoke, 200)).await.unwrap();
    assert!(changes.has_changed().unwrap());
    assert_ne!(
        before,
        catalog
            .structure_revision(CatalogScope::Profile, root_filter())
            .await
            .unwrap()
    );
    assert_eq!(
        profile_ids(&catalog, root_filter()).await,
        ["s_guest", "s_existing"]
    );
    let restored = catalog.record("s_guest").await.unwrap().unwrap();
    assert_eq!(restored.home_room, None);
    assert_eq!(restored.status.latest.unwrap().run, next);
}

#[tokio::test]
async fn pending_session_count_dedups_and_respects_prefix_archive_and_child_sessions() {
    let dir = tempdir().unwrap();
    let (root, store, owner) = open_test_root(dir.path()).await;
    let catalog =
        SessionCatalog::new(root.data_writer().unwrap(), owner.clone(), "s_".into()).unwrap();

    create_session(&root, "s_root", "Root", 1_000, None).await;
    create_session(&root, "s_child", "Child", 1_100, Some("s_root")).await;
    create_session(&root, "s_archived", "Archived", 1_200, None).await;
    root.set_session_archived::<serde_json::Value>("s_archived", true, 1_250)
        .await
        .unwrap();
    create_session(&root, "other_root", "Other", 1_300, None).await;

    // Two pending interactions on one session must deduplicate to 1.
    establish_pending_interactions(&store, &owner, "s_root", &["req-1", "req-2"], 2_000).await;
    // Archived session and other-prefix session must not inflate root_filter() count.
    establish_pending_interactions(&store, &owner, "s_archived", &["req-arch"], 2_100).await;
    establish_pending_interactions(&store, &owner, "other_root", &["req-other"], 2_200).await;

    let with_root_only = catalog
        .page(
            CatalogScope::Profile,
            None,
            Position::Start,
            root_filter(),
            10,
        )
        .await
        .unwrap();
    assert_eq!(with_root_only.pending_session_count, 1);

    // Pending child session is still counted even when roots_only = true.
    establish_pending_interactions(&store, &owner, "s_child", &["req-child"], 2_300).await;
    let with_child_pending = catalog
        .page(
            CatalogScope::Profile,
            None,
            Position::Start,
            root_filter(),
            10,
        )
        .await
        .unwrap();
    assert_eq!(with_child_pending.pending_session_count, 2);

    // Archived-only filter sees only the archived pending session.
    let mut archived_filter = root_filter();
    archived_filter.base.archived_only = true;
    let archived_page = catalog
        .page(
            CatalogScope::Profile,
            None,
            Position::Start,
            archived_filter,
            10,
        )
        .await
        .unwrap();
    assert_eq!(archived_page.pending_session_count, 1);
}

#[tokio::test]
async fn page_by_id_matches_prefix_membership_and_enforces_revision() {
    let dir = tempdir().unwrap();
    let (root, _store, owner) = open_test_root(dir.path()).await;
    let catalog =
        SessionCatalog::new(root.data_writer().unwrap(), owner.clone(), "s_".into()).unwrap();

    create_session(&root, "s_01", "One", 1_000, None).await;
    create_session(&root, "s_02", "Two", 1_100, Some("s_01")).await;
    create_session(&root, "s_03", "Three", 1_200, None).await;
    root.set_session_archived::<serde_json::Value>("s_03", true, 1_250)
        .await
        .unwrap();
    create_session(&root, "s_04", "Four", 1_300, None).await;
    create_session(&root, "s_retired", "Retired", 1_400, None).await;
    let retired_rev = root
        .get_session::<serde_json::Value>("s_retired")
        .await
        .unwrap()
        .unwrap()
        .revision;
    root.remove_session_family("s_retired", retired_rev)
        .await
        .unwrap();
    create_session(&root, "other_01", "Other", 1_500, None).await;

    let full_filter = Filter {
        base: CatalogFilter {
            roots_only: false,
            archived_only: false,
            include_archived: true,
        },
        activity: maka_agent_state::session_catalog::ActivityFilter::All,
        room: None,
        side: SideQuestions::Any,
        exclude_incognito: false,
        grouped_only: false,
        exclude_scheduled: false,
    };
    let reference = catalog
        .page(
            CatalogScope::IdPrefix("s_".into()),
            None,
            Position::Start,
            full_filter,
            32,
        )
        .await
        .unwrap();
    let mut expected_ids: Vec<String> = reference
        .sessions
        .iter()
        .map(|record| record.metadata.id.clone())
        .collect();
    expected_ids.sort();
    assert_eq!(expected_ids, vec!["s_01", "s_02", "s_03", "s_04"]);

    let mut after = None;
    let mut revision = None;
    let mut collected = Vec::new();
    let mut pages = 0;
    loop {
        let page = catalog
            .page_by_id(Some("s_".into()), revision.clone(), after, 2)
            .await
            .unwrap();
        pages += 1;
        for record in page.sessions {
            collected.push(record.metadata.id);
        }
        revision = Some(page.revision);
        match page.next_after_id {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    assert_eq!(pages, 2);
    assert_eq!(collected, expected_ids);

    // Mutating catalog invalidates continuation under the previous revision.
    let first = catalog
        .page_by_id(Some("s_".into()), None, None, 2)
        .await
        .unwrap();
    create_session(&root, "s_05", "Five", 1_600, None).await;
    let err = catalog
        .page_by_id(
            Some("s_".into()),
            Some(first.revision),
            first.next_after_id,
            2,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, maka_event_log::StoreError::RevisionConflict { .. }),
        "expected RevisionConflict, got {err:?}"
    );
}

#[tokio::test]
async fn room_guests_have_distinct_reactions_and_can_only_mutate_their_own_posts() {
    use maka_agent_facts::room::{RoomActor, RoomAuthor, RoomReaction};
    use maka_agent_state::room::{Post, RoomStore};
    use maka_event_log::StoreError;

    let dir = tempdir().unwrap();
    let (root, _store, owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let rooms = RoomStore::new(data.clone(), owner);
    create_session(&root, "s_room", "Room", 1_000, None).await;
    data.write(rooms.create_statement("s_room".into()))
        .await
        .unwrap();

    let human = RoomActor::GuestHuman {
        membership_id: "one".into(),
    };
    let agent = RoomActor::GuestAgent {
        membership_id: "one".into(),
    };
    let other = RoomActor::GuestHuman {
        membership_id: "two".into(),
    };
    let posts = [
        ("owner", RoomAuthor::Human, RoomActor::Human),
        (
            "human",
            RoomAuthor::GuestHuman {
                membership_id: "one".into(),
                display_name: "Sam".into(),
            },
            human,
        ),
        (
            "agent",
            RoomAuthor::GuestAgent {
                membership_id: "one".into(),
                display_name: "Sam".into(),
                owner_name: None,
            },
            agent,
        ),
        (
            "other",
            RoomAuthor::GuestHuman {
                membership_id: "two".into(),
                display_name: "Sam".into(),
            },
            other,
        ),
    ];
    for (i, (id, author, actor)) in posts.iter().enumerate() {
        data.write(rooms.post_statement(Post {
            session: "s_room".into(),
            id: (*id).into(),
            at: UnixMillis(1_100 + i as i64),
            author: author.clone(),
            content: serde_json::from_value(json!({"text": "original"})).unwrap(),
            reply_to: None,
            mentions: vec![],
            deliveries: vec![],
            published_evidence: vec![],
        }))
        .await
        .unwrap();
        data.write(rooms.react_statement(
            "s_room".into(),
            "owner".into(),
            actor.clone(),
            "👀".into(),
            Some(true),
            UnixMillis(1_200 + i as i64),
        ))
        .await
        .unwrap();
    }
    let owner_post = rooms.get("s_room", "owner").await.unwrap().unwrap();
    assert_eq!(
        owner_post.reactions,
        [RoomReaction {
            emoji: "👀".into(),
            actors: posts.iter().map(|(_, _, actor)| actor.clone()).collect(),
        }]
    );
    for (id, author, sender) in &posts {
        let edit = |actor| {
            rooms.edit_message_statement(
                "s_room".into(),
                (*id).into(),
                actor,
                "edited".into(),
                UnixMillis(1_300),
            )
        };
        let delete = |actor| {
            rooms.delete_message_statement("s_room".into(), (*id).into(), actor, UnixMillis(1_400))
        };
        for (_, _, guest) in &posts[1..] {
            if guest != sender {
                assert!(matches!(
                    data.write(edit(guest.clone())).await,
                    Err(StoreError::InvalidTransition(_))
                ));
                assert!(matches!(
                    data.write(delete(guest.clone())).await,
                    Err(StoreError::InvalidTransition(_))
                ));
            }
        }
        let edited = data.write(edit(sender.clone())).await.unwrap();
        assert_eq!(&edited.author, author);
        assert_eq!(edited.content.text, "edited");
        let deleted = data.write(delete(sender.clone())).await.unwrap();
        assert_eq!(deleted.deleted_at, Some(1_400));
    }
}

#[tokio::test]
async fn revision_by_id_and_room_revision_track_room_amendments() {
    let dir = tempdir().unwrap();
    let (root, _store, owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let catalog = SessionCatalog::new(data.clone(), owner.clone(), "s_".into()).unwrap();
    let rooms = maka_agent_state::room::RoomStore::new(data.clone(), owner.clone());

    create_session(&root, "s_agent", "Agent", 1_000, None).await;
    create_session(&root, "s_room", "Room", 1_100, None).await;
    data.write(rooms.create_statement("s_room".into()))
        .await
        .unwrap();

    let rev0 = catalog.revision_by_id(Some("s_".into())).await.unwrap();
    let page0 = catalog
        .page_by_id(Some("s_".into()), None, None, 10)
        .await
        .unwrap();
    assert_eq!(rev0, page0.revision);
    let agent0 = page0
        .sessions
        .iter()
        .find(|r| r.metadata.id == "s_agent")
        .unwrap();
    let room0 = page0
        .sessions
        .iter()
        .find(|r| r.metadata.id == "s_room")
        .unwrap();
    assert!(!agent0.is_room);
    assert_eq!(agent0.room_revision, None);
    assert!(room0.is_room);
    assert_eq!(room0.room_revision, Some(0));

    // Posting a Room message advances tail and catalog revision.
    let content: maka_agent_facts::input::MessageInput =
        serde_json::from_value(json!({"text": "hello", "displayText": null})).unwrap();
    data.write(rooms.post_statement(maka_agent_state::room::Post {
        session: "s_room".into(),
        id: "rm_1".into(),
        at: UnixMillis(1_200),
        author: maka_agent_facts::room::RoomAuthor::Human,
        content,
        reply_to: None,
        mentions: Vec::new(),
        deliveries: Vec::new(),
        published_evidence: Vec::new(),
    }))
    .await
    .unwrap();
    let rev1 = catalog.revision_by_id(Some("s_".into())).await.unwrap();
    assert_ne!(rev1, rev0);
    let room1 = catalog.record("s_room").await.unwrap().unwrap();
    assert_eq!(room1.room_revision, Some(0));
    assert_eq!(
        room1
            .last_message
            .as_ref()
            .map(|m| m.tail_message_id.as_str()),
        Some("rm_1")
    );

    // Editing and deleting Room messages both bump room_revision and revision_by_id.
    data.write(rooms.edit_message_statement(
        "s_room".into(),
        "rm_1".into(),
        maka_agent_facts::room::RoomActor::Human,
        "edited".into(),
        UnixMillis(1_300),
    ))
    .await
    .unwrap();
    let rev2 = catalog.revision_by_id(Some("s_".into())).await.unwrap();
    assert_ne!(rev2, rev1);
    let room2 = catalog.record("s_room").await.unwrap().unwrap();
    assert_eq!(room2.room_revision, Some(1));

    data.write(rooms.delete_message_statement(
        "s_room".into(),
        "rm_1".into(),
        maka_agent_facts::room::RoomActor::Human,
        UnixMillis(1_400),
    ))
    .await
    .unwrap();
    let rev3 = catalog.revision_by_id(Some("s_".into())).await.unwrap();
    assert_ne!(rev3, rev2);
    let room3 = catalog.record("s_room").await.unwrap().unwrap();
    assert_eq!(room3.room_revision, Some(2));

    // Unrelated plugin_data writes leave revision_by_id unchanged.
    let ns = maka_plugin_core::storage::Namespace::new(
        "maka.test.noncatalog",
        maka_plugin_core::scope::Scope::Profile,
    )
    .unwrap();
    root.plugin_data_batch(
        &ns,
        vec![maka_plugin_core::storage::Mutation {
            key: "k".into(),
            expected_revision: None,
            data: maka_plugin_core::storage::Data::Present(json!({"v": 1})),
        }],
    )
    .await
    .unwrap();
    assert_eq!(
        catalog.revision_by_id(Some("s_".into())).await.unwrap(),
        rev3
    );
}

fn run_spec(session: &str, owner: &RunOwner, input: ContentRef, empty: &ContentRef) -> RunSpec {
    RunSpec {
        schema_version: SCHEMA_VERSION,
        session_id: session.into(),
        owner: owner.clone(),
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
        host_capabilities: Default::default(),
        network_approval_ceiling: None,
        filesystem_approval_ceiling: None,
        backend: BackendSpec::Model {
            binding: test_binding(),
            descriptor: empty.clone(),
        },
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
        system_prompt: empty.clone(),
        tool_selection: empty.clone(),
        input,
        budget: Budget {
            tokens: None,
            retries: 1,
            deadline: None,
        },
        budget_basis: None,
    }
}

async fn scoped_ids(catalog: &SessionCatalog, scope: CatalogScope, filter: Filter) -> Vec<String> {
    catalog
        .page(scope, None, Position::Start, filter, 20)
        .await
        .unwrap()
        .sessions
        .into_iter()
        .map(|r| r.metadata.id)
        .collect()
}

async fn profile_ids(catalog: &SessionCatalog, filter: Filter) -> Vec<String> {
    scoped_ids(catalog, CatalogScope::Profile, filter).await
}

#[tokio::test]
async fn a_list_can_leave_out_the_conversations_a_schedule_started() {
    let dir = tempdir().unwrap();
    let (root, _store, owner) = open_test_root(dir.path()).await;
    let catalog =
        SessionCatalog::new(root.data_writer().unwrap(), owner.clone(), "s_".into()).unwrap();
    let (check, worker) = ("s_check".to_owned(), "s_worker".to_owned());
    create_session(&root, "s_baka", "Baka", 1, None).await;
    root.create_session(
        &check,
        "fp-check",
        &json!({"title": "Patrol", "parentSessionId": "s_baka", "scheduleId": "task-1"}),
        2,
    )
    .await
    .unwrap();
    create_session(&root, &worker, "Worker", 3, Some("s_baka")).await;
    let children = || CatalogScope::Owned {
        id_prefix: "s_".into(),
        selection: maka_event_log::sessions::CatalogSelection::Children("s_baka".into()),
        title_query: String::new(),
    };
    let everything = Filter {
        base: CatalogFilter {
            roots_only: false,
            ..root_filter().base
        },
        ..root_filter()
    };
    let kept = Filter {
        exclude_scheduled: true,
        ..everything.clone()
    };
    assert_eq!(
        scoped_ids(&catalog, children(), everything).await,
        [worker.clone(), check]
    );
    let page = catalog
        .page(children(), None, Position::Start, kept, 20)
        .await
        .unwrap();
    assert_eq!(page.total_count, Some(1));
    assert_eq!(page.sessions[0].metadata.id, worker);
}

async fn assert_only_needs_you(catalog: &SessionCatalog, filter: Filter, expected_id: &str) {
    let page = catalog
        .page(CatalogScope::Profile, None, Position::Start, filter, 1)
        .await
        .unwrap();
    let ids: Vec<&str> = page
        .sessions
        .iter()
        .map(|r| r.metadata.id.as_str())
        .collect();
    assert_eq!(ids, vec![expected_id]);
    assert!(page.next_cursor.is_none());
}

async fn terminate_run(store: &Store, run: RunId, at: i64) {
    let claim = store.claim(run).await.unwrap();
    let head = maka_agent_state::Head::from(&store.frontier(run).await.unwrap());
    let fact = Fact::RunTerminated {
        terminal: Terminal::Completed,
        diagnostic: None,
    };
    store
        .append(
            &claim,
            head,
            vec![Change::new(fact, UnixMillis(at))],
            vec![],
        )
        .await
        .unwrap();
}

async fn create_bound_session(
    root: &RootStore,
    id: &str,
    title: &str,
    workspace_path: &str,
    project_name: &str,
    created_at: u64,
) -> Uuid {
    let writer = root.data_writer().unwrap();
    let plan = root
        .plan_available_project(
            maka_event_log::projects::ProjectRegistration {
                identity: format!("dir:{workspace_path}"),
                name: project_name.into(),
                path: workspace_path.into(),
                is_worktree: false,
            },
            created_at,
            &writer,
        )
        .await
        .unwrap();
    let (ws, title_owned, fp) = (
        workspace_path.to_owned(),
        title.to_owned(),
        format!("fp-{id}"),
    );
    let creation = root
        .prepare_session_creation(
            maka_event_log::root_store::SessionCreationRequest {
                id,
                fingerprint: &fp,
                owner_scope: "test/agent",
                workspace: move |pid| json!({"kind": "directory", "path": ws, "projectId": pid}),
                project: Some(plan),
                now: created_at,
            },
            &writer,
            move |b| Ok(json!({"title": title_owned, "labels": [], "pinned": false, "workspace": b, "boundary_revision": 1})),
        )
        .await
        .unwrap();
    writer.write(creation).await.unwrap();
    let rec = root
        .get_session::<serde_json::Value>(id)
        .await
        .unwrap()
        .unwrap();
    let bid = Uuid::parse_str(rec.configuration["workspace"]["id"].as_str().unwrap()).unwrap();
    let binding = root
        .workspace_binding::<serde_json::Value>(bid)
        .await
        .unwrap()
        .unwrap();
    Uuid::parse_str(binding.workspace["projectId"].as_str().unwrap()).unwrap()
}

async fn admit_user_message(
    store: &Store,
    owner: &RunOwner,
    session: &str,
    text: &str,
    at: i64,
) -> RunId {
    let empty = ContentBlob::json(&json!({})).unwrap();
    let content = MessageInput::from(text.to_string());
    let msg = RootSourceMessage {
        message: DeliveredMessage {
            message_id: format!("m-{}", Uuid::new_v4()),
            submitted_content_digest: content.content_digest().unwrap(),
            content: content.clone(),
            origin: None,
        },
        unprepared_content: content,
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
    let spec = run_spec(session, owner, input.reference().clone(), empty.reference());
    store
        .admit(Admission::new(spec, UnixMillis(at), vec![empty, input]))
        .await
        .unwrap()
        .facts[0]
        .run
}

async fn establish_side_lineage(
    catalog: &SessionCatalog,
    store: &Store,
    owner: &RunOwner,
    parent: &str,
    child: &str,
    at: i64,
) {
    let source = store
        .session_history(owner.clone(), parent.into())
        .capture()
        .await
        .unwrap();
    let origin = maka_agent_facts::session::BranchOrigin {
        parent_session_id: parent.into(),
        position: maka_agent_facts::session::ForkPosition::End,
        side: true,
    };
    catalog
        .apply(
            child.into(),
            maka_agent_state::session_catalog::ControlCommand {
                id: maka_agent_facts::durable::FactId::new(),
                at: UnixMillis(at),
                expected_revision: 0,
                edit: maka_agent_state::session_catalog::ControlEdit::EstablishLineage {
                    lineage: maka_agent_facts::session::Lineage::Branch { origin },
                    source,
                },
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn catalog_key_filtering_preserves_tie_breakers_pinned_rooms_workspaces_side_pending_and_cursors()
 {
    let dir = tempdir().unwrap();
    let (root, store, owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let catalog = SessionCatalog::new(data.clone(), owner.clone(), "s_".into()).unwrap();
    let rooms = store.rooms(owner.clone());

    for (id, title) in [("s_pin_b", "Pinned B"), ("s_pin_a", "Pinned A")] {
        let cfg = json!({"title": title, "labels": [], "pinned": true});
        root.create_session(id, &format!("fp-{id}"), &cfg, 1_000)
            .await
            .unwrap();
    }

    let (ws_a, ws_b) = (dir.path().join("ws-alpha"), dir.path().join("ws-beta"));
    std::fs::create_dir_all(&ws_a).unwrap();
    std::fs::create_dir_all(&ws_b).unwrap();
    let (ws_a_s, ws_b_s) = (
        ws_a.to_string_lossy().into_owned(),
        ws_b.to_string_lossy().into_owned(),
    );
    let proj_a =
        create_bound_session(&root, "s_ws_alpha", "Needle Alpha", &ws_a_s, "Alpha", 2_000).await;
    let _proj_b =
        create_bound_session(&root, "s_ws_beta", "Beta Plain", &ws_b_s, "Beta", 2_500).await;

    create_session(&root, "s_plain", "Needle Plain", 1_500, None).await;
    admit_user_message(&store, &owner, "s_plain", "hello plain", 5_000).await;

    // Post rm-1 (at=7_000) before rm-2 (at=6_000): updated_at must reflect MAX(at)=7_000 while
    // tail/preview/recorded_at/recency reflect the latest sequence rm-2 (at=6_000).
    create_session(&root, "s_room", "Team Room", 1_200, None).await;
    data.write(rooms.create_statement("s_room".into()))
        .await
        .unwrap();
    for (id, at, text) in [
        ("rm-1", 7_000, "earlier seq newer at"),
        ("rm-2", 6_000, "hello room"),
    ] {
        let post = maka_agent_state::room::Post {
            session: "s_room".into(),
            id: id.into(),
            at: UnixMillis(at),
            author: maka_agent_facts::room::RoomAuthor::Human,
            content: MessageInput::from(text.to_string()),
            reply_to: None,
            mentions: Vec::new(),
            deliveries: Vec::new(),
            published_evidence: Vec::new(),
        };
        data.write(rooms.post_statement(post)).await.unwrap();
    }

    create_session(&root, "s_side_quiet", "Quiet Side", 3_000, None).await;
    establish_side_lineage(&catalog, &store, &owner, "s_plain", "s_side_quiet", 3_010).await;
    create_session(&root, "s_side_pending", "Pending Side", 3_100, None).await;
    establish_side_lineage(&catalog, &store, &owner, "s_plain", "s_side_pending", 3_110).await;
    establish_pending_interactions(&store, &owner, "s_side_pending", &["req-side-1"], 4_500).await;

    let expected = vec![
        "s_pin_a",
        "s_pin_b",
        "s_room",
        "s_plain",
        "s_side_pending",
        "s_ws_beta",
        "s_ws_alpha",
    ];
    let full = catalog
        .page(
            CatalogScope::Profile,
            None,
            Position::Start,
            root_filter(),
            20,
        )
        .await
        .unwrap();
    assert_eq!(
        full.sessions
            .iter()
            .map(|r| r.metadata.id.as_str())
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(full.pending_session_count, 1);

    let room_rec = full
        .sessions
        .iter()
        .find(|r| r.metadata.id == "s_room")
        .unwrap();
    assert!(room_rec.is_room);
    assert_eq!(room_rec.metadata.updated_at, 7_000);
    assert_eq!(
        room_rec.last_message.as_ref().map(|m| (
            m.tail_message_id.as_str(),
            m.preview.as_deref(),
            m.recorded_at
        )),
        Some(("rm-2", Some("hello room"), 6_000))
    );

    let plain_rec = full
        .sessions
        .iter()
        .find(|r| r.metadata.id == "s_plain")
        .unwrap();
    assert!(!plain_rec.is_room);
    assert_eq!(plain_rec.metadata.updated_at, 5_000);
    assert_eq!(
        plain_rec.last_message.as_ref().map(|m| m.recorded_at),
        Some(5_000)
    );

    let side_rec = full
        .sessions
        .iter()
        .find(|r| r.metadata.id == "s_side_pending")
        .unwrap();
    assert_eq!(side_rec.status.pending_interaction_since, Some(4_510));

    let f_needs = Filter {
        activity: maka_agent_state::session_catalog::ActivityFilter::NeedsYou,
        ..root_filter()
    };
    let f_sides = Filter {
        side: SideQuestions::Of("s_plain".into()),
        ..root_filter()
    };
    let f_room = Filter {
        room: Some(true),
        ..root_filter()
    };
    let f_non_room = Filter {
        room: Some(false),
        ..root_filter()
    };
    assert_eq!(profile_ids(&catalog, f_needs).await, vec!["s_side_pending"]);
    assert_eq!(
        profile_ids(&catalog, f_sides).await,
        vec!["s_side_pending", "s_side_quiet"]
    );
    assert_eq!(profile_ids(&catalog, f_room).await, vec!["s_room"]);
    assert_eq!(
        profile_ids(&catalog, f_non_room).await,
        vec![
            "s_pin_a",
            "s_pin_b",
            "s_plain",
            "s_side_pending",
            "s_ws_beta",
            "s_ws_alpha"
        ]
    );

    let owned = |sel, q: &str| CatalogScope::Owned {
        id_prefix: "s_".into(),
        selection: sel,
        title_query: q.into(),
    };
    assert_eq!(
        scoped_ids(
            &catalog,
            owned(maka_event_log::sessions::CatalogSelection::All, ""),
            root_filter()
        )
        .await,
        expected
    );
    assert_eq!(
        scoped_ids(
            &catalog,
            owned(maka_event_log::sessions::CatalogSelection::All, "Needle"),
            root_filter()
        )
        .await,
        vec!["s_plain", "s_ws_alpha"]
    );
    assert_eq!(
        scoped_ids(&catalog, CatalogScope::Workspace(ws_b_s), root_filter()).await,
        vec!["s_ws_beta"]
    );
    assert_eq!(
        scoped_ids(
            &catalog,
            owned(
                maka_event_log::sessions::CatalogSelection::Project(proj_a),
                ""
            ),
            root_filter()
        )
        .await,
        vec!["s_ws_alpha"]
    );

    let rev = full.revision.clone();
    let (mut forward, mut cursor) = (Vec::new(), None);
    loop {
        let pos = cursor.clone().map_or(Position::Start, Position::After);
        let p = catalog
            .page(
                CatalogScope::Profile,
                Some(rev.clone()),
                pos,
                root_filter(),
                2,
            )
            .await
            .unwrap();
        forward.extend(p.sessions.into_iter().map(|r| r.metadata.id));
        match p.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    assert_eq!(forward, expected);

    let (mut back_pages, mut prev) = (Vec::new(), Some("s_ws_alpha".to_string()));
    while let Some(anchor) = prev {
        let p = catalog
            .page(
                CatalogScope::Profile,
                Some(rev.clone()),
                Position::Before(anchor),
                root_filter(),
                2,
            )
            .await
            .unwrap();
        back_pages.push(
            p.sessions
                .into_iter()
                .map(|r| r.metadata.id)
                .collect::<Vec<_>>(),
        );
        prev = p.previous_cursor;
    }
    back_pages.reverse();
    let back_flat: Vec<String> = back_pages.into_iter().flatten().collect();
    assert_eq!(back_flat, &expected[..expected.len() - 1]);

    let at_pin_b = catalog
        .page(
            CatalogScope::Profile,
            Some(rev),
            Position::At("s_pin_b".into()),
            root_filter(),
            2,
        )
        .await
        .unwrap();
    assert_eq!(
        at_pin_b
            .sessions
            .iter()
            .map(|r| r.metadata.id.as_str())
            .collect::<Vec<_>>(),
        vec!["s_pin_b", "s_room"]
    );
    assert_eq!(at_pin_b.previous_cursor.as_deref(), Some("s_pin_b"));
    assert_eq!(at_pin_b.next_cursor.as_deref(), Some("s_room"));
}

#[tokio::test]
async fn catalog_historical_cutoff_and_owner_isolation_for_admissions_and_pending() {
    let dir = tempdir().unwrap();
    let (root, store, owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let catalog = SessionCatalog::new(data.clone(), owner.clone(), "s_".into()).unwrap();
    let f_needs = Filter {
        activity: maka_agent_state::session_catalog::ActivityFilter::NeedsYou,
        ..root_filter()
    };

    create_session(&root, "s_src", "Source", 1_000, None).await;
    let src_run = admit_user_message(&store, &owner, "s_src", "source msg", 1_100).await;
    terminate_run(&store, src_run, 1_200).await;
    let src_rev = root
        .get_session::<serde_json::Value>("s_src")
        .await
        .unwrap()
        .unwrap()
        .revision;
    let src_history = store.session_history(owner.clone(), "s_src".into());
    let guard = root
        .session("s_src")
        .await
        .unwrap()
        .revision_guard(&data, src_rev)
        .unwrap();
    let captured = src_history
        .capture_fork_snapshot(
            maka_agent_facts::history_snapshot::SnapshotId::new(),
            maka_agent_facts::session::ForkPosition::End,
            guard,
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();

    create_session(&root, "s_mid", "Midpoint", 3_000, None).await;
    // Give s_mid a valid live pending interaction for owner so limit=1 + next_cursor.is_none()
    // assertions below detect any false positive from KEYS_BASE_SQL before records() re-filters.
    establish_pending_interactions(&store, &owner, "s_mid", &["req-mid"], 3_000).await;
    create_session(&root, "s_cut", "Cutoff Session", 1_050, None).await;

    // Establish an unanswered pending interaction on pre_run (t=5_000), verify it surfaces
    // while live, then terminate pre_run without answering so the pending row remains with live=0.
    establish_pending_interactions(&store, &owner, "s_cut", &["req-pre"], 5_000).await;
    let pre_run = store.latest_run("s_cut".into()).await.unwrap().unwrap();
    assert_eq!(
        profile_ids(&catalog, f_needs.clone()).await,
        vec!["s_cut", "s_mid"]
    );
    terminate_run(&store, pre_run, 5_100).await;

    assert_only_needs_you(&catalog, f_needs.clone(), "s_mid").await;
    assert_eq!(
        profile_ids(&catalog, root_filter()).await,
        vec!["s_cut", "s_mid", "s_src"]
    );

    // Adopt the historical snapshot onto s_cut at t=2_000.
    let target_history = store.session_history(owner.clone(), "s_cut".into());
    let empty = ContentBlob::json(&json!({})).unwrap();
    let src_ref = captured.snapshot().reference().clone();
    let input = ContentBlob::json(&RunInput::HistorySource {
        source: src_ref.clone(),
        resume_discovery: false,
    })
    .unwrap();
    let mut adopt_spec = run_spec(
        "s_cut",
        &owner,
        input.reference().clone(),
        empty.reference(),
    );
    adopt_spec.origin = RunOrigin::Forked {
        source_run: src_run,
        source: src_ref,
    };
    adopt_spec.trigger = Trigger::HistorySource;
    adopt_spec.backend = BackendSpec::Historical {};
    adopt_spec.budget.retries = 0;

    let adoption = captured
        .snapshot()
        .adopt(
            &target_history,
            Uuid::new_v4(),
            adopt_spec,
            UnixMillis(2_000),
            vec![empty, input],
        )
        .unwrap();
    let guard = root
        .session("s_src")
        .await
        .unwrap()
        .revision_guard(&data, src_rev)
        .unwrap();
    data.write(captured.guard(&src_history, guard, adoption).unwrap())
        .await
        .unwrap();

    // Historical cutoff drops pre-marker t=5_000 admission below s_mid (3_000).
    assert_eq!(
        profile_ids(&catalog, root_filter()).await,
        vec!["s_mid", "s_cut", "s_src"]
    );

    // Tucked side question stays hidden; residual pre-marker pending row must not surface it.
    establish_side_lineage(&catalog, &store, &owner, "s_src", "s_cut", 2_100).await;
    assert_eq!(
        profile_ids(&catalog, root_filter()).await,
        vec!["s_mid", "s_src"]
    );
    assert_only_needs_you(&catalog, f_needs.clone(), "s_mid").await;

    // Live post-marker pending interaction from a different RunOwner must stay owner-isolated.
    let other_owner: RunOwner = serde_json::from_value(
        json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
    )
    .unwrap();
    let other_catalog =
        SessionCatalog::new(data.clone(), other_owner.clone(), "s_".into()).unwrap();
    establish_pending_interactions(&store, &other_owner, "s_cut", &["req-other-owner"], 5_500)
        .await;
    assert_eq!(
        profile_ids(&catalog, root_filter()).await,
        vec!["s_mid", "s_src"]
    );
    assert_only_needs_you(&catalog, f_needs.clone(), "s_mid").await;
    assert_eq!(
        profile_ids(&other_catalog, f_needs.clone()).await,
        vec!["s_cut"]
    );

    // Live post-marker pending interaction for owner surfaces s_cut and ranks it above s_mid.
    establish_pending_interactions(&store, &owner, "s_cut", &["req-post"], 6_000).await;
    assert_eq!(
        profile_ids(&catalog, root_filter()).await,
        vec!["s_cut", "s_mid", "s_src"]
    );
    let post_needs = catalog
        .page(CatalogScope::Profile, None, Position::Start, f_needs, 10)
        .await
        .unwrap();
    assert_eq!(
        post_needs
            .sessions
            .iter()
            .map(|r| (r.metadata.id.as_str(), r.status.pending_interaction_since))
            .collect::<Vec<_>>(),
        vec![("s_cut", Some(6_010)), ("s_mid", Some(3_010))]
    );
}

#[tokio::test]
async fn cold_archived_historical_session_preserves_sort_order_across_v100_upgrade_and_thaw() {
    let dir = tempdir().unwrap();
    let (root, store, owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let catalog = SessionCatalog::new(data.clone(), owner.clone(), "s_".into()).unwrap();

    // Seed s_src (t=1_100), s_mid (t=3_000), and s_cut (pre-cutoff run at t=5_000,
    // then historical snapshot adoption at t=2_000). Effective order must be [s_mid, s_cut, s_src].
    create_session(&root, "s_src", "Source", 1_000, None).await;
    let src_run = admit_user_message(&store, &owner, "s_src", "source msg", 1_100).await;
    terminate_run(&store, src_run, 1_200).await;
    let src_rev = root
        .get_session::<serde_json::Value>("s_src")
        .await
        .unwrap()
        .unwrap()
        .revision;
    let src_history = store.session_history(owner.clone(), "s_src".into());
    let guard = root
        .session("s_src")
        .await
        .unwrap()
        .revision_guard(&data, src_rev)
        .unwrap();
    let captured = src_history
        .capture_fork_snapshot(
            maka_agent_facts::history_snapshot::SnapshotId::new(),
            maka_agent_facts::session::ForkPosition::End,
            guard,
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();

    create_session(&root, "s_mid", "Midpoint", 3_000, None).await;
    create_session(&root, "s_cut", "Cutoff Session", 1_050, None).await;
    let pre_run = admit_user_message(&store, &owner, "s_cut", "pre-cutoff", 5_000).await;
    terminate_run(&store, pre_run, 5_100).await;

    let target_history = store.session_history(owner.clone(), "s_cut".into());
    let empty = ContentBlob::json(&json!({})).unwrap();
    let src_ref = captured.snapshot().reference().clone();
    let input = ContentBlob::json(&RunInput::HistorySource {
        source: src_ref.clone(),
        resume_discovery: false,
    })
    .unwrap();
    let mut adopt_spec = run_spec(
        "s_cut",
        &owner,
        input.reference().clone(),
        empty.reference(),
    );
    adopt_spec.origin = RunOrigin::Forked {
        source_run: src_run,
        source: src_ref,
    };
    adopt_spec.trigger = Trigger::HistorySource;
    adopt_spec.backend = BackendSpec::Historical {};
    adopt_spec.budget.retries = 0;

    let adoption = captured
        .snapshot()
        .adopt(
            &target_history,
            Uuid::new_v4(),
            adopt_spec,
            UnixMillis(2_000),
            vec![empty, input],
        )
        .unwrap();
    let guard = root
        .session("s_src")
        .await
        .unwrap()
        .revision_guard(&data, src_rev)
        .unwrap();
    data.write(captured.guard(&src_history, guard, adoption).unwrap())
        .await
        .unwrap();

    // Ensure snapshot catalog summary is materialized and order is [s_mid, s_cut, s_src].
    assert_eq!(
        profile_ids(&catalog, root_filter()).await,
        vec!["s_mid", "s_cut", "s_src"]
    );

    // Freeze s_cut into agent_session_archives (removes hot history & snapshot adoptions).
    let owner_json_for_freeze = serde_json::to_string(&owner).unwrap();
    let frozen = maka_agent_state::cold_archive::freeze_session(
        &data,
        owner_json_for_freeze,
        "s_cut".into(),
        10_000,
    )
    .await
    .unwrap();
    assert!(matches!(
        frozen,
        maka_agent_state::cold_archive::FreezeOutcome::Frozen { .. }
    ));

    // Roll schema back to pre-v100 state on disk, then reopen RootStore so real Migration 100
    // (SQL + backfill_archived_catalog_activity data callback) executes end-to-end.
    drop(catalog);
    drop(target_history);
    drop(src_history);
    drop(store);
    drop(data);
    root.shutdown().await.unwrap();
    drop(root);

    let db_path = dir
        .path()
        .join("root")
        .join(maka_event_log::root::ROOT_DATABASE);
    {
        let c = rusqlite::Connection::open(&db_path).unwrap();
        maka_event_log::content::register_sql_functions(&c).unwrap();
        c.create_scalar_function(
            "maka_nfc",
            1,
            rusqlite::functions::FunctionFlags::SQLITE_UTF8
                | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC
                | rusqlite::functions::FunctionFlags::SQLITE_INNOCUOUS,
            |ctx| ctx.get::<String>(0),
        )
        .unwrap();
        c.execute_batch(
            "DROP TRIGGER IF EXISTS agent_catalog_messages_insert;
             DROP TRIGGER IF EXISTS agent_catalog_messages_update;
             DROP TRIGGER IF EXISTS agent_catalog_messages_delete;
             DROP INDEX IF EXISTS agent_catalog_sessions_activity;
             ALTER TABLE agent_catalog_sessions DROP COLUMN activity_at;
             ALTER TABLE agent_catalog_revision DROP COLUMN message_revision;
             DELETE FROM _sqlx_migrations WHERE version = 100;",
        )
        .unwrap();
    }

    let root_owner = RootOwner::open_existing(
        &dir.path().join("root"),
        &RootNamespaces {
            ownership: dir.path().join("owners"),
            control: dir.path().join("control"),
        },
    )
    .unwrap();
    let migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    let root = Arc::new(
        RootStore::open(Arc::new(root_owner), &migrations)
            .await
            .unwrap(),
    );
    let data = root.data_writer().unwrap();
    let store = Store::new(data.clone(), DriverDomain::new(data.clone()).unwrap()).unwrap();
    let catalog = SessionCatalog::new(data.clone(), owner.clone(), "s_".into()).unwrap();
    let owner_json = serde_json::to_string(&owner).unwrap();

    struct ReadArchiveAndActivity(String, String);
    impl maka_event_log::connection::Query for ReadArchiveAndActivity {
        type Output = (bool, i64);
        fn execute(
            self,
            c: &rusqlite::Connection,
        ) -> Result<Self::Output, maka_event_log::StoreError> {
            let archived = maka_agent_state::cold_archive::is_archived_sync(c, &self.0, &self.1)?;
            let activity_at: i64 = c.query_row(
                "SELECT activity_at FROM agent_catalog_sessions WHERE owner=?1 AND session=?2",
                rusqlite::params![self.0, self.1],
                |r| r.get(0),
            )?;
            Ok((archived, activity_at))
        }
    }

    // Before thaw: s_cut is still frozen, activity_at respects historical cutoff (not 5_000),
    // and catalog order matches [s_mid, s_cut, s_src].
    let (archived_before, activity_before) = data
        .query(ReadArchiveAndActivity(owner_json.clone(), "s_cut".into()))
        .await
        .unwrap();
    assert!(archived_before);
    assert!(
        activity_before < 3_000,
        "frozen historical session must not adopt pre-cutoff t=5_000 admission (got {activity_before})"
    );
    assert_eq!(
        profile_ids(&catalog, root_filter()).await,
        vec!["s_mid", "s_cut", "s_src"]
    );

    let cut_history = store.session_history(owner.clone(), "s_cut".into());
    let cut = cut_history.capture().await.unwrap();
    let _ = cut_history.latest(&cut).await.unwrap();
    assert!(
        data.query(ReadArchiveAndActivity(owner_json.clone(), "s_cut".into()))
            .await
            .unwrap()
            .0
    );
    assert!(
        maka_agent_state::cold_archive::ensure_thawed(&data, &owner, "s_cut")
            .await
            .unwrap()
    );
    let (archived_after, activity_after) = data
        .query(ReadArchiveAndActivity(owner_json, "s_cut".into()))
        .await
        .unwrap();
    assert!(!archived_after);
    assert_eq!(activity_after, activity_before);
    assert_eq!(
        profile_ids(&catalog, root_filter()).await,
        vec!["s_mid", "s_cut", "s_src"]
    );
}

#[tokio::test]
async fn mark_read_without_message_id_commits_current_durable_tail_atomically() {
    let dir = tempdir().unwrap();
    let (root, store, owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let catalog = SessionCatalog::new(data.clone(), owner.clone(), "s_".into()).unwrap();

    create_session(&root, "s_stream", "Streaming", 1_000, None).await;
    let run1 = admit_user_message(&store, &owner, "s_stream", "first", 1_100).await;
    terminate_run(&store, run1, 1_200).await;
    let first_record = catalog.record("s_stream").await.unwrap().unwrap();
    let first_tail = first_record
        .last_message
        .as_ref()
        .unwrap()
        .tail_message_id
        .clone();
    assert!(first_record.read_state.has_unread);

    // A second message arrives so first_tail becomes stale.
    let run2 = admit_user_message(&store, &owner, "s_stream", "second", 1_300).await;
    terminate_run(&store, run2, 1_400).await;
    let second_record = catalog.record("s_stream").await.unwrap().unwrap();
    let second_tail = second_record
        .last_message
        .as_ref()
        .unwrap()
        .tail_message_id
        .clone();
    assert_ne!(first_tail, second_tail);

    struct MarkReadTx {
        catalog: SessionCatalog,
        session: String,
        id: maka_agent_facts::durable::FactId,
        at: UnixMillis,
        expected_message_id: Option<String>,
    }
    impl maka_event_log::writeback::Statement for MarkReadTx {
        type Value = Option<(maka_agent_state::session_catalog::Record, bool)>;
        type Output = Self::Value;
        fn execute(
            &self,
            c: &rusqlite::Connection,
        ) -> Result<maka_event_log::writeback::Prepared<Self::Value>, maka_event_log::StoreError>
        {
            let value = self.catalog.mark_read_in_tx(
                c,
                &self.session,
                self.id,
                self.at,
                self.expected_message_id.as_deref(),
            )?;
            let changed = value.as_ref().is_some_and(|(_, changed)| *changed);
            Ok(maka_event_log::writeback::Prepared {
                value,
                changed,
                notification: maka_event_log::writeback::Notification::NONE,
            })
        }
        fn committed(value: Self::Value) -> Self::Output {
            value
        }
        fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
            false
        }
    }

    let (observed, changed) = data
        .write(MarkReadTx {
            catalog: catalog.clone(),
            session: "s_stream".into(),
            id: maka_agent_facts::durable::FactId::new(),
            at: UnixMillis(1_500),
            expected_message_id: Some(first_tail),
        })
        .await
        .unwrap()
        .unwrap();
    assert!(!changed);
    assert!(observed.read_state.has_unread);
    assert_eq!(
        observed
            .last_message
            .as_ref()
            .map(|m| m.tail_message_id.as_str()),
        Some(second_tail.as_str())
    );
    assert_eq!(observed.read_state.last_read_message_id, None);
    assert_eq!(observed.control_revision, second_record.control_revision);

    let (after, changed) = data
        .write(MarkReadTx {
            catalog: catalog.clone(),
            session: "s_stream".into(),
            id: maka_agent_facts::durable::FactId::new(),
            at: UnixMillis(1_600),
            expected_message_id: None,
        })
        .await
        .unwrap()
        .unwrap();
    assert!(changed);
    assert!(!after.read_state.has_unread);
    assert_eq!(
        after.read_state.last_read_message_id.as_deref(),
        Some(second_tail.as_str())
    );
}

#[tokio::test]
async fn room_unread_count_excludes_own_and_deleted_messages_and_tracks_mute() {
    use maka_agent_facts::room::{RoomActor, RoomAuthor};
    use maka_agent_state::room::{Post, RoomStore};

    let dir = tempdir().unwrap();
    let (root, _store, owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let rooms = RoomStore::new(data.clone(), owner.clone());
    let catalog = SessionCatalog::new(data.clone(), owner, "s_".into()).unwrap();
    create_session(&root, "s_room", "Room", 1_000, None).await;
    data.write(rooms.create_statement("s_room".into()))
        .await
        .unwrap();

    let post = |id: &str, author: RoomAuthor, at: i64| Post {
        session: "s_room".into(),
        id: id.into(),
        at: UnixMillis(at),
        author,
        content: serde_json::from_value(json!({"text": id})).unwrap(),
        reply_to: None,
        mentions: Vec::new(),
        deliveries: Vec::new(),
        published_evidence: Vec::new(),
    };
    let active_or_unread = Filter {
        activity: maka_agent_state::session_catalog::ActivityFilter::ActiveOrUnread,
        ..root_filter()
    };

    struct MarkReadTx {
        catalog: SessionCatalog,
        session: String,
        id: maka_agent_facts::durable::FactId,
        at: UnixMillis,
        expected_message_id: Option<String>,
    }
    impl maka_event_log::writeback::Statement for MarkReadTx {
        type Value = Option<(maka_agent_state::session_catalog::Record, bool)>;
        type Output = Self::Value;
        fn execute(
            &self,
            c: &rusqlite::Connection,
        ) -> Result<maka_event_log::writeback::Prepared<Self::Value>, maka_event_log::StoreError>
        {
            let value = self.catalog.mark_read_in_tx(
                c,
                &self.session,
                self.id,
                self.at,
                self.expected_message_id.as_deref(),
            )?;
            let changed = value.as_ref().is_some_and(|(_, changed)| *changed);
            Ok(maka_event_log::writeback::Prepared {
                value,
                changed,
                notification: maka_event_log::writeback::Notification::NONE,
            })
        }
        fn committed(value: Self::Value) -> Self::Output {
            value
        }
        fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
            false
        }
    }

    let initial = catalog.record("s_room").await.unwrap().unwrap();
    assert!(initial.is_room);
    assert_eq!(initial.read_state.unread_count, 0);
    assert!(!initial.read_state.has_unread);
    assert!(!initial.muted);
    assert!(
        profile_ids(&catalog, active_or_unread.clone())
            .await
            .is_empty()
    );

    data.write(rooms.post_statement(post("own", RoomAuthor::Human, 1_100)))
        .await
        .unwrap();
    let own = catalog.record("s_room").await.unwrap().unwrap();
    assert_eq!(own.read_state.unread_count, 0);
    assert!(!own.read_state.has_unread);
    assert!(
        profile_ids(&catalog, active_or_unread.clone())
            .await
            .is_empty()
    );

    data.write(rooms.post_statement(post("scheduled", RoomAuthor::Scheduled, 1_200)))
        .await
        .unwrap();
    data.write(rooms.post_statement(post(
        "deleted",
        RoomAuthor::GuestHuman {
            membership_id: "guest-1".into(),
            display_name: "Guest".into(),
        },
        1_300,
    )))
    .await
    .unwrap();
    data.write(rooms.delete_message_statement(
        "s_room".into(),
        "deleted".into(),
        RoomActor::Human,
        UnixMillis(1_400),
    ))
    .await
    .unwrap();
    let unread = catalog.record("s_room").await.unwrap().unwrap();
    assert_eq!(unread.read_state.unread_count, 1);
    assert!(unread.read_state.has_unread);
    assert_eq!(
        profile_ids(&catalog, active_or_unread.clone()).await,
        vec!["s_room"]
    );

    let (read, changed) = data
        .write(MarkReadTx {
            catalog: catalog.clone(),
            session: "s_room".into(),
            id: maka_agent_facts::durable::FactId::new(),
            at: UnixMillis(1_500),
            expected_message_id: None,
        })
        .await
        .unwrap()
        .unwrap();
    assert!(changed);
    assert_eq!(read.read_state.unread_count, 0);
    assert!(!read.read_state.has_unread);
    assert!(
        profile_ids(&catalog, active_or_unread.clone())
            .await
            .is_empty()
    );

    // An own message advances last_sequence without unread_count, so the Room
    // must leave active_or_unread instead of being stuck by stale cursor math.
    data.write(rooms.post_statement(post("own-after-read", RoomAuthor::Human, 1_600)))
        .await
        .unwrap();
    let own_after_read = catalog.record("s_room").await.unwrap().unwrap();
    assert_eq!(own_after_read.read_state.unread_count, 0);
    assert!(!own_after_read.read_state.has_unread);
    assert!(
        profile_ids(&catalog, active_or_unread.clone())
            .await
            .is_empty()
    );

    data.write(rooms.post_statement(post(
        "unread-1",
        RoomAuthor::GuestHuman {
            membership_id: "guest-2".into(),
            display_name: "Guest".into(),
        },
        1_700,
    )))
    .await
    .unwrap();
    data.write(rooms.post_statement(post("unread-2", RoomAuthor::Scheduled, 1_800)))
        .await
        .unwrap();
    assert_eq!(
        catalog
            .record("s_room")
            .await
            .unwrap()
            .unwrap()
            .read_state
            .unread_count,
        2
    );
    data.write(rooms.delete_message_statement(
        "s_room".into(),
        "unread-1".into(),
        RoomActor::Human,
        UnixMillis(1_900),
    ))
    .await
    .unwrap();
    let after_delete = catalog.record("s_room").await.unwrap().unwrap();
    assert_eq!(after_delete.read_state.unread_count, 1);
    assert!(after_delete.read_state.has_unread);
    assert_eq!(
        profile_ids(&catalog, active_or_unread.clone()).await,
        vec!["s_room"]
    );

    catalog.rebuild("s_room".into()).await.unwrap();
    let rebuilt = catalog.record("s_room").await.unwrap().unwrap();
    assert_eq!(rebuilt.read_state.unread_count, 1);
    assert!(rebuilt.read_state.has_unread);
    assert_eq!(
        profile_ids(&catalog, active_or_unread.clone()).await,
        vec!["s_room"]
    );

    data.write(rooms.set_muted_statement("s_room".into(), true))
        .await
        .unwrap();
    let muted = catalog.record("s_room").await.unwrap().unwrap();
    assert!(muted.muted);
    assert!(rooms.state("s_room").await.unwrap().muted);

    data.write(rooms.set_muted_statement("s_room".into(), false))
        .await
        .unwrap();
    let unmuted = catalog.record("s_room").await.unwrap().unwrap();
    assert!(!unmuted.muted);
    assert!(!rooms.state("s_room").await.unwrap().muted);
}

#[tokio::test]
async fn room_guest_member_disambiguation_and_renaming() {
    use maka_agent_facts::room::{RoomAuthor, RoomMember, RoomPosition};
    use maka_agent_state::room::{
        Post, RoomStore,
        invite::{AgentHint, Invite, Redemption},
        projection::{ProjectedMember, RoomRequest},
    };

    let dir = tempdir().unwrap();
    let (root, _store, owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let rooms = RoomStore::new(data.clone(), owner.clone());
    create_session(&root, "s_room", "Design Room", 100, None).await;
    data.write(rooms.create_statement("s_room".into()))
        .await
        .unwrap();

    let hash = [7u8; 32];
    let expires = u64::MAX / 4;
    rooms
        .issue_invite(Invite {
            id: "inv_collab".into(),
            room: "s_room".into(),
            hash,
            label: "collab".into(),
            mode: "collaborate".into(),
            max_uses: 4,
            expires_at: expires,
        })
        .await
        .unwrap();
    rooms
        .issue_invite(Invite {
            id: "inv_chat".into(),
            room: "s_room".into(),
            hash,
            label: "chat".into(),
            mode: "chat_only".into(),
            max_uses: 2,
            expires_at: expires,
        })
        .await
        .unwrap();

    let alice_id = rooms
        .redeem(
            "inv_collab".into(),
            hash,
            Redemption {
                peer: "peer_alice".into(),
                join_id: "join_alice".into(),
                name: "Alice".into(),
                agent: Some(AgentHint {
                    session_id: "s_alice_baka".into(),
                    title: "Baka".into(),
                }),
            },
        )
        .await
        .unwrap();
    let bob_id = rooms
        .redeem(
            "inv_collab".into(),
            hash,
            Redemption {
                peer: "peer_bob".into(),
                join_id: "join_bob".into(),
                name: "Bob".into(),
                agent: Some(AgentHint {
                    session_id: "s_bob_baka".into(),
                    title: "Baka".into(),
                }),
            },
        )
        .await
        .unwrap();
    let carol_id = rooms
        .redeem(
            "inv_chat".into(),
            hash,
            Redemption {
                peer: "peer_carol".into(),
                join_id: "join_carol".into(),
                name: "Carol".into(),
                // Bind an AgentHint on a chat_only invite to independently verify mode != "collaborate" enforcement.
                agent: Some(AgentHint {
                    session_id: "s_carol_chat_only".into(),
                    title: "ChatOnlyBaka".into(),
                }),
            },
        )
        .await
        .unwrap();

    // 1. Disambiguation on Home roster and Guest projection for duplicate "Baka" agents.
    let state = rooms.state("s_room").await.unwrap();
    let alice_agent = state
        .members
        .iter()
        .find(|m| m.session_id == format!("guest_agent_{alice_id}"))
        .unwrap();
    let bob_agent = state
        .members
        .iter()
        .find(|m| m.session_id == format!("guest_agent_{bob_id}"))
        .unwrap();
    assert_eq!(alice_agent.title, "Baka");
    assert_eq!(alice_agent.owner_name.as_deref(), Some("Alice"));
    assert_eq!(bob_agent.title, "Baka");
    assert_eq!(bob_agent.owner_name.as_deref(), Some("Bob"));

    let projected = rooms
        .project("peer_alice", &alice_id, RoomRequest::State)
        .await
        .unwrap();
    let proj_alice = projected
        .members
        .iter()
        .find(|m| m.id == format!("guest_agent_{alice_id}"))
        .unwrap();
    let proj_bob = projected
        .members
        .iter()
        .find(|m| m.id == format!("guest_agent_{bob_id}"))
        .unwrap();
    assert_eq!(proj_alice.name, "Baka");
    assert_eq!(proj_alice.owner_name.as_deref(), Some("Alice"));
    assert_eq!(proj_bob.name, "Baka");
    assert_eq!(proj_bob.owner_name.as_deref(), Some("Bob"));

    // 2. Message projection: both new guest_post and legacy messages (owner_name: None) resolve owner_name.
    let (_, alice_author, _, _) = rooms
        .guest_post(
            "peer_alice".into(),
            alice_id.clone(),
            true,
            "hello from alice baka".into(),
            vec![],
        )
        .await
        .unwrap();
    assert!(matches!(
        &alice_author,
        RoomAuthor::GuestAgent {
            display_name,
            owner_name: Some(owner),
            ..
        } if display_name == "Baka" && owner == "Alice"
    ));
    assert!(alice_author.to_string().contains("Alice"));
    let alice_post = Post {
        session: "s_room".into(),
        id: "m_new".into(),
        at: UnixMillis(200),
        author: alice_author,
        content: "hello from alice baka".into(),
        reply_to: None,
        mentions: vec![],
        deliveries: vec![],
        published_evidence: vec![],
    };
    let first_posted = data
        .write(rooms.post_statement(alice_post.clone()))
        .await
        .unwrap();
    // Duplicate submission of the same GuestAgent post (carrying derived owner_name) must stay idempotent.
    let duplicate_posted = data.write(rooms.post_statement(alice_post)).await.unwrap();
    assert_eq!(duplicate_posted.sequence, first_posted.sequence);
    assert!(matches!(
        &duplicate_posted.author,
        RoomAuthor::GuestAgent {
            display_name,
            owner_name: Some(owner),
            ..
        } if display_name == "Baka" && owner == "Alice"
    ));
    // Legacy persisted message without owner_name field.
    data.write(rooms.post_statement(Post {
        session: "s_room".into(),
        id: "m_legacy".into(),
        at: UnixMillis(201),
        author: RoomAuthor::GuestAgent {
            membership_id: bob_id.clone(),
            display_name: "Baka".into(),
            owner_name: None,
        },
        content: "legacy bob baka".into(),
        reply_to: None,
        mentions: vec![],
        deliveries: vec![],
        published_evidence: vec![],
    }))
    .await
    .unwrap();
    data.write(rooms.pin_statement("s_room".into(), "m_new".into(), true, UnixMillis(205)))
        .await
        .unwrap();

    // Persisted body_json must never store derived ownerName so legacy readers stay unaffected.
    struct RawBody(&'static str);
    impl maka_event_log::connection::Query for RawBody {
        type Output = String;
        fn execute(self, db: &rusqlite::Connection) -> Result<String, maka_event_log::StoreError> {
            Ok(db.query_row(
                "SELECT body_json FROM agent_room_messages WHERE message=?",
                [self.0],
                |r| r.get(0),
            )?)
        }
    }
    let raw_new_body = data.query(RawBody("m_new")).await.unwrap();
    assert!(
        !raw_new_body.contains("ownerName"),
        "derived ownerName must not be persisted into body_json: {raw_new_body}"
    );

    let page = rooms
        .page("s_room".into(), None, RoomPosition::Start, 10)
        .await
        .unwrap();
    assert_eq!(page.items.len(), 2);
    assert!(matches!(
        &page.items[1].author,
        RoomAuthor::GuestAgent {
            membership_id,
            display_name,
            owner_name: Some(owner),
        } if membership_id == &bob_id && display_name == "Baka" && owner == "Bob"
    ));

    // 3. Home renames Alice and Alice's agent -> revision bumps and messages reflect new names.
    let alice_member = rooms.membership("peer_alice", &alice_id).await.unwrap();
    let rev_before = alice_member.watermark(&data).await.unwrap().revision;
    let renamed = data
        .write(rooms.rename_guest_member_statement(
            "s_room".into(),
            alice_id.clone(),
            Some("  Alice Lin  ".into()),
            Some("  Design Baka  ".into()),
        ))
        .await
        .unwrap();
    assert_eq!(renamed.human_display_name, "Alice Lin");
    assert_eq!(renamed.agent_title.as_deref(), Some("Design Baka"));
    let rev_after_home = alice_member.watermark(&data).await.unwrap().revision;
    assert!(rev_after_home > rev_before);

    let page_after = rooms
        .page("s_room".into(), None, RoomPosition::Start, 10)
        .await
        .unwrap();
    assert!(matches!(
        &page_after.items[0].author,
        RoomAuthor::GuestAgent {
            display_name,
            owner_name: Some(owner),
            ..
        } if display_name == "Design Baka" && owner == "Alice Lin"
    ));

    // ContextSnapshotQuery must resolve updated Guest author names in both recent and pinned slices.
    let snapshot = rooms.context_snapshot("s_room", 10, vec![]).await.unwrap();
    assert!(matches!(
        &snapshot.recent[0].author,
        RoomAuthor::GuestAgent {
            display_name,
            owner_name: Some(owner),
            ..
        } if display_name == "Design Baka" && owner == "Alice Lin"
    ));
    assert!(matches!(
        &snapshot.pinned[0].author,
        RoomAuthor::GuestAgent {
            display_name,
            owner_name: Some(owner),
            ..
        } if display_name == "Design Baka" && owner == "Alice Lin"
    ));

    // Chat-only member cannot set agent_title.
    assert!(
        data.write(rooms.rename_guest_member_statement(
            "s_room".into(),
            carol_id.clone(),
            None,
            Some("Ghost Baka".into()),
        ))
        .await
        .is_err()
    );

    // 4. Guest renames self -> succeeds and bumps revision; attempting to rename another guest is rejected.
    let updated_proj = rooms
        .project(
            "peer_bob",
            &bob_id,
            RoomRequest::UpdateMemberName {
                membership_id: Some(bob_id.clone()),
                human_display_name: Some("Bob Chen".into()),
                agent_title: Some("Infra Baka".into()),
            },
        )
        .await
        .unwrap();
    let rev_after_guest = alice_member.watermark(&data).await.unwrap().revision;
    assert!(rev_after_guest > rev_after_home);
    let updated_bob_agent = updated_proj
        .members
        .iter()
        .find(|m| m.id == format!("guest_agent_{bob_id}"))
        .unwrap();
    assert_eq!(updated_bob_agent.name, "Infra Baka");
    assert_eq!(updated_bob_agent.owner_name.as_deref(), Some("Bob Chen"));

    // Cross-guest privilege escalation must be rejected by Home.
    assert!(
        rooms
            .project(
                "peer_bob",
                &bob_id,
                RoomRequest::UpdateMemberName {
                    membership_id: Some(alice_id.clone()),
                    human_display_name: Some("Hijacked".into()),
                    agent_title: None,
                },
            )
            .await
            .is_err()
    );
    let state_after_reject = rooms.state("s_room").await.unwrap();
    let alice_human = state_after_reject
        .members
        .iter()
        .find(|m| m.session_id == format!("guest_human_{alice_id}"))
        .unwrap();
    assert_eq!(alice_human.title, "Alice Lin");

    // 5. Validation: blank, too-long (>128 UTF-8 bytes), control chars, and empty patch rejected.
    for bad in ["", "   ", &"a".repeat(129), "bad\nname"] {
        assert!(
            data.write(rooms.rename_guest_member_statement(
                "s_room".into(),
                bob_id.clone(),
                Some(bad.into()),
                None,
            ))
            .await
            .is_err(),
            "expected rejection for {bad:?}"
        );
    }
    assert!(
        data.write(rooms.rename_guest_member_statement(
            "s_room".into(),
            bob_id.clone(),
            None,
            None,
        ))
        .await
        .is_err()
    );

    // 6. Cross-version deserialization compatibility.
    let legacy_author: RoomAuthor = serde_json::from_value(json!({
        "kind": "guest_agent",
        "membershipId": "m1",
        "displayName": "Baka"
    }))
    .unwrap();
    assert_eq!(
        legacy_author,
        RoomAuthor::GuestAgent {
            membership_id: "m1".into(),
            display_name: "Baka".into(),
            owner_name: None,
        }
    );
    let legacy_member: RoomMember = serde_json::from_value(json!({
        "sessionId": "guest_agent_m1",
        "title": "Baka",
        "workspacePath": "",
        "activity": "idle"
    }))
    .unwrap();
    assert_eq!(legacy_member.owner_name, None);

    let legacy_projected: ProjectedMember =
        serde_json::from_value(json!({"id": "guest_agent_m1", "name": "Baka"})).unwrap();
    assert_eq!(legacy_projected.owner_name, None);

    #[derive(serde::Deserialize)]
    struct LegacyProjectedMember {
        id: String,
        name: String,
    }
    let wire = serde_json::to_value(&ProjectedMember {
        id: "guest_agent_m1".into(),
        name: "Baka".into(),
        owner_name: Some("Alice".into()),
        avatar_id: None,
    })
    .unwrap();
    let decoded_old: LegacyProjectedMember = serde_json::from_value(wire).unwrap();
    assert_eq!(decoded_old.id, "guest_agent_m1");
    assert_eq!(decoded_old.name, "Baka");

    // 7. Revoked member disappears from active Guest roster, keeps historical ProjectedMessage name + owner,
    // AND reaction-only exited guest still projects avatar_id in historical_members.
    let bob_avatar_bytes = b"bob-reaction-avatar".to_vec();
    let bob_avatar_id = maka_agent_facts::room::room_avatar_id(&bob_avatar_bytes);
    let bob_upload = maka_agent_state::artifacts::Upload::new(
        maka_agent_state::artifacts::SessionScope {
            owner: owner.clone(),
            session: "s_room".into(),
        },
        bob_avatar_id.clone(),
        bob_avatar_id.clone(),
        maka_agent_facts::artifact::Artifact {
            id: maka_agent_facts::artifact::upload_artifact_id("s_room", &bob_avatar_id),
            session_id: "s_room".into(),
            turn_id: format!("upload_{bob_avatar_id}"),
            created_at: 245,
            name: format!("{bob_avatar_id}.jpg"),
            kind: maka_agent_facts::artifact::ArtifactKind::Image,
            size_bytes: bob_avatar_bytes.len() as u64,
            mime_type: Some("image/jpeg".into()),
            summary: Some(maka_agent_facts::artifact::content_digest(
                &bob_avatar_bytes,
            )),
            source: maka_agent_facts::artifact::ArtifactSource::UserUpload,
        },
        bob_avatar_bytes,
    )
    .prepare_statement()
    .unwrap();
    data.write(rooms.set_guest_avatar_statement(
        "peer_bob".into(),
        bob_id.clone(),
        false,
        Some(bob_avatar_id.clone()),
        Some(bob_upload),
    ))
    .await
    .unwrap();
    data.write(rooms.post_statement(Post {
        session: "s_room".into(),
        id: "m_react_only".into(),
        at: UnixMillis(250),
        author: RoomAuthor::Human,
        content: serde_json::from_value(json!({"text": "react-only target"})).unwrap(),
        reply_to: None,
        mentions: vec![],
        deliveries: vec![],
        published_evidence: vec![],
    }))
    .await
    .unwrap();
    rooms
        .project(
            "peer_bob",
            &bob_id,
            RoomRequest::React {
                message_id: "m_react_only".into(),
                emoji: "👍".into(),
                remove: false,
            },
        )
        .await
        .unwrap();
    rooms.revoke_member(&bob_id, None).await.unwrap();
    let react_only_page = rooms
        .project(
            "peer_alice",
            &alice_id,
            RoomRequest::Page {
                position: RoomPosition::Tail,
                through: None,
                limit: 1,
            },
        )
        .await
        .unwrap();
    assert_eq!(react_only_page.items.len(), 1);
    assert_eq!(react_only_page.items[0].id, "m_react_only");
    assert!(
        react_only_page.historical_members.iter().any(|m| {
            m.id == format!("guest_human_{bob_id}")
                && m.avatar_id.as_deref() == Some(bob_avatar_id.as_str())
        }),
        "reaction-only revoked guest must carry avatar_id in RoomProjection.historical_members"
    );
    let after_revoke = rooms
        .project(
            "peer_alice",
            &alice_id,
            RoomRequest::Page {
                position: RoomPosition::Start,
                through: None,
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert!(
        !after_revoke
            .members
            .iter()
            .any(|m| m.id == format!("guest_agent_{bob_id}")),
        "revoked member must not appear in active roster"
    );
    let bob_msg = after_revoke
        .items
        .iter()
        .find(|m| m.id == "m_legacy")
        .unwrap();
    assert_eq!(bob_msg.author, format!("guest_agent_{bob_id}"));
    assert_eq!(bob_msg.author_name.as_deref(), Some("Infra Baka"));
    assert_eq!(bob_msg.author_owner_name.as_deref(), Some("Bob Chen"));

    // 8. Same agent title and owner name must not duplicate as "Alice · Alice".
    assert_eq!(
        maka_agent_facts::room::format_guest_agent_label("Alice", Some("alice")),
        "Alice"
    );
    let same_name_author = RoomAuthor::GuestAgent {
        membership_id: "m_same".into(),
        display_name: "Alice".into(),
        owner_name: Some("alice".into()),
    };
    assert_eq!(
        same_name_author.to_string(),
        "Guest agent \"Alice\" (m_same)"
    );

    // 9. Archived room must reject Home rename inside the write transaction.
    root.set_session_archived::<serde_json::Value>("s_room", true, 300)
        .await
        .unwrap();
    assert!(matches!(
        data.write(rooms.rename_guest_member_statement(
            "s_room".into(),
            alice_id.clone(),
            Some("Should Fail".into()),
            None,
        ))
        .await,
        Err(maka_event_log::StoreError::SessionNotFound)
    ));
}

#[tokio::test]
async fn room_rename_owner_local_and_remote_members() {
    use maka_agent_facts::room::{RoomAuthor, RoomPosition};
    use maka_agent_state::room::{
        Post, RoomStore,
        invite::{Invite, Redemption},
        projection::RoomRequest,
    };

    let dir = tempdir().unwrap();
    let (root, _store, owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let rooms = RoomStore::new(data.clone(), owner);

    create_session(&root, "s_room_a", "Room A", 100, None).await;
    create_session(&root, "s_room_b", "Room B", 101, None).await;
    create_session(&root, "s_baka", "Baka", 102, None).await;
    create_session(&root, "s_outsider", "Outsider", 103, None).await;

    data.write(rooms.create_statement("s_room_a".into()))
        .await
        .unwrap();
    data.write(rooms.create_statement("s_room_b".into()))
        .await
        .unwrap();
    data.write(rooms.add_members_statement(
        "s_room_a".into(),
        vec!["s_baka".into()],
        UnixMillis(110),
    ))
    .await
    .unwrap();
    data.write(rooms.add_members_statement(
        "s_room_b".into(),
        vec!["s_baka".into()],
        UnixMillis(111),
    ))
    .await
    .unwrap();

    let remote_root = "aa".repeat(32);
    data.write(
        rooms
            .remote_member_statement(
                "s_room_a".into(),
                remote_root.clone(),
                "s_remote".into(),
                Some(UnixMillis(112)),
            )
            .with_metadata(Some("Remote Baka".into()), Some("Linux Box".into())),
    )
    .await
    .unwrap();

    let hash = [9u8; 32];
    rooms
        .issue_invite(Invite {
            id: "inv_local_rename".into(),
            room: "s_room_a".into(),
            hash,
            label: "guest".into(),
            mode: "chat_only".into(),
            max_uses: 2,
            expires_at: u64::MAX / 4,
        })
        .await
        .unwrap();
    let guest_id = rooms
        .redeem(
            "inv_local_rename".into(),
            hash,
            Redemption {
                peer: "peer_guest".into(),
                join_id: "j_guest".into(),
                name: "Guest".into(),
                agent: None,
            },
        )
        .await
        .unwrap();
    let membership = rooms.membership("peer_guest", &guest_id).await.unwrap();

    // 1. Local agent rename takes effect across Room state, page, context, and Guest projection
    //    without mutating session_control.title or other Rooms containing the same session.
    let wm_before = membership.watermark(&data).await.unwrap();
    let renamed = data
        .write(rooms.rename_member_statement(
            "s_room_a".into(),
            None,
            "s_baka".into(),
            "  Architect Baka  ".into(),
        ))
        .await
        .unwrap();
    assert_eq!(renamed.display_name.as_deref(), Some("Architect Baka"));
    assert_eq!(renamed.title, "Architect Baka");
    let wm_after = membership.watermark(&data).await.unwrap();
    assert!(wm_after.revision > wm_before.revision);

    // No-op rename must not bump revision.
    data.write(rooms.rename_member_statement(
        "s_room_a".into(),
        None,
        "s_baka".into(),
        "Architect Baka".into(),
    ))
    .await
    .unwrap();
    assert_eq!(
        membership.watermark(&data).await.unwrap().revision,
        wm_after.revision
    );

    let state_a = rooms.state("s_room_a").await.unwrap();
    assert_eq!(
        state_a
            .members
            .iter()
            .find(|m| m.session_id == "s_baka" && m.root_id.is_none())
            .unwrap()
            .title,
        "Architect Baka"
    );
    let page_a = rooms
        .page("s_room_a".into(), None, RoomPosition::Tail, 10)
        .await
        .unwrap();
    assert_eq!(
        page_a
            .participants
            .iter()
            .find(|m| m.session_id == "s_baka")
            .unwrap()
            .title,
        "Architect Baka"
    );
    let ctx_a = rooms.context_snapshot("s_room_a", 5, vec![]).await.unwrap();
    assert_eq!(
        ctx_a
            .members
            .iter()
            .find(|m| m.session_id == "s_baka" && m.root_id.is_none())
            .unwrap()
            .title,
        "Architect Baka"
    );
    let state_b = rooms.state("s_room_b").await.unwrap();
    assert_eq!(
        state_b
            .members
            .iter()
            .find(|m| m.session_id == "s_baka")
            .unwrap()
            .title,
        "Baka",
        "alias in Room A must not leak into Room B"
    );
    assert_eq!(
        root.get_session::<serde_json::Value>("s_baka")
            .await
            .unwrap()
            .unwrap()
            .configuration["title"],
        json!("Baka"),
        "underlying session_control.title must remain unchanged"
    );

    let projected = rooms
        .project("peer_guest", &guest_id, RoomRequest::State)
        .await
        .unwrap();
    assert!(
        projected.members.iter().any(|m| m.name == "Architect Baka"),
        "Guest RoomProjection must reflect local agent alias"
    );

    // 2. Clearing local alias with whitespace restores underlying session title.
    let cleared = data
        .write(rooms.rename_member_statement(
            "s_room_a".into(),
            None,
            "s_baka".into(),
            "   ".into(),
        ))
        .await
        .unwrap();
    assert_eq!(cleared.display_name, None);
    assert_eq!(cleared.title, "Baka");
    assert_eq!(
        rooms
            .state("s_room_a")
            .await
            .unwrap()
            .members
            .iter()
            .find(|m| m.session_id == "s_baka")
            .unwrap()
            .title,
        "Baka"
    );

    // 3. Remote member alias survives metadata refresh and falls back to updated member_title when cleared.
    let remote_renamed = data
        .write(rooms.rename_member_statement(
            "s_room_a".into(),
            Some(remote_root.clone()),
            "s_remote".into(),
            "GPU Worker".into(),
        ))
        .await
        .unwrap();
    assert_eq!(remote_renamed.display_name.as_deref(), Some("GPU Worker"));
    assert_eq!(remote_renamed.title, "GPU Worker");
    data.write(
        rooms
            .remote_member_statement(
                "s_room_a".into(),
                remote_root.clone(),
                "s_remote".into(),
                Some(UnixMillis(120)),
            )
            .with_metadata(
                Some("Synced Upstream Title".into()),
                Some("Linux Box".into()),
            ),
    )
    .await
    .unwrap();
    let state_after_sync = rooms.state("s_room_a").await.unwrap();
    assert_eq!(
        state_after_sync
            .members
            .iter()
            .find(|m| m.root_id.as_deref() == Some(remote_root.as_str())
                && m.session_id == "s_remote")
            .unwrap()
            .title,
        "GPU Worker",
        "remote metadata sync must not clobber explicit room display_name"
    );
    let proj_remote = rooms
        .project("peer_guest", &guest_id, RoomRequest::State)
        .await
        .unwrap();
    assert!(proj_remote.members.iter().any(|m| m.name == "GPU Worker"));
    let remote_cleared = data
        .write(rooms.rename_member_statement(
            "s_room_a".into(),
            Some(remote_root.clone()),
            "s_remote".into(),
            "".into(),
        ))
        .await
        .unwrap();
    assert_eq!(remote_cleared.display_name, None);
    assert_eq!(remote_cleared.title, "Synced Upstream Title");

    // 3b. Untitled remote member (member_title IS NULL, as added by Workbench) must stay in
    //     Guest projection and remain @mentionable after renaming and clearing its alias,
    //     without leaking the raw cross-root URI.
    data.write(rooms.remote_member_statement(
        "s_room_a".into(),
        remote_root.clone(),
        "s_untitled_remote".into(),
        Some(UnixMillis(121)),
    ))
    .await
    .unwrap();
    data.write(rooms.rename_member_statement(
        "s_room_a".into(),
        Some(remote_root.clone()),
        "s_untitled_remote".into(),
        "Temp Remote Alias".into(),
    ))
    .await
    .unwrap();
    let proj_untitled_aliased = rooms
        .project("peer_guest", &guest_id, RoomRequest::State)
        .await
        .unwrap();
    let untitled_opaque_id = proj_untitled_aliased
        .members
        .iter()
        .find(|m| m.name == "Temp Remote Alias")
        .expect("aliased untitled remote member must appear in Guest projection")
        .id
        .clone();
    assert!(untitled_opaque_id.starts_with("agent_"));
    assert!(!untitled_opaque_id.contains("s_untitled_remote"));
    assert!(!untitled_opaque_id.contains(&remote_root));

    let untitled_cleared = data
        .write(rooms.rename_member_statement(
            "s_room_a".into(),
            Some(remote_root.clone()),
            "s_untitled_remote".into(),
            "".into(),
        ))
        .await
        .unwrap();
    assert_eq!(untitled_cleared.display_name, None);
    assert_eq!(untitled_cleared.title, "s_untitled_remote");

    let proj_untitled_cleared = rooms
        .project("peer_guest", &guest_id, RoomRequest::State)
        .await
        .unwrap();
    let untitled_after_clear = proj_untitled_cleared
        .members
        .iter()
        .find(|m| m.id == untitled_opaque_id)
        .expect("clearing alias on untitled remote member must not drop it from Guest roster");
    assert_eq!(untitled_after_clear.name, untitled_opaque_id);
    assert!(!untitled_after_clear.name.contains("maka://root/"));

    let (_, _, resolved_mentions, _) = rooms
        .guest_post(
            "peer_guest".into(),
            guest_id.clone(),
            false,
            "ping untitled remote".into(),
            vec![untitled_opaque_id.clone()],
        )
        .await
        .expect("Guest @mention of untitled remote member must succeed after alias clear");
    assert_eq!(
        resolved_mentions,
        vec![format!(
            "maka://root/{remote_root}/session/s_untitled_remote"
        )]
    );

    // 4. Owner ("human") in-room nickname flows to RoomState, RoomContextSnapshot, and Guest projection,
    //    and clears back to default ("Human").
    let owner_renamed = data
        .write(rooms.rename_member_statement(
            "s_room_a".into(),
            None,
            "human".into(),
            "  Captain Wang  ".into(),
        ))
        .await
        .unwrap();
    assert_eq!(owner_renamed.display_name.as_deref(), Some("Captain Wang"));
    assert_eq!(owner_renamed.title, "Captain Wang");
    let state_owner = rooms.state("s_room_a").await.unwrap();
    assert_eq!(
        state_owner.owner_display_name.as_deref(),
        Some("Captain Wang")
    );
    let ctx_owner = rooms.context_snapshot("s_room_a", 5, vec![]).await.unwrap();
    assert_eq!(
        ctx_owner.owner_display_name.as_deref(),
        Some("Captain Wang")
    );
    let proj_owner = rooms
        .project("peer_guest", &guest_id, RoomRequest::State)
        .await
        .unwrap();
    assert_eq!(
        proj_owner
            .members
            .iter()
            .find(|m| m.id == "human")
            .unwrap()
            .name,
        "Captain Wang"
    );
    let owner_cleared = data
        .write(rooms.rename_member_statement("s_room_a".into(), None, "human".into(), "   ".into()))
        .await
        .unwrap();
    assert_eq!(owner_cleared.display_name, None);
    assert_eq!(owner_cleared.title, "Human");
    assert_eq!(
        rooms.state("s_room_a").await.unwrap().owner_display_name,
        None
    );
    assert_eq!(
        rooms
            .project("peer_guest", &guest_id, RoomRequest::State)
            .await
            .unwrap()
            .members
            .iter()
            .find(|m| m.id == "human")
            .unwrap()
            .name,
        "Human"
    );

    // 5. Validation and membership guards: control chars, >128 UTF-8 bytes, non-member, and archived room.
    assert!(
        data.write(
            rooms.rename_member_statement(
                "s_room_a".into(),
                None,
                "s_baka".into(),
                "bad
name"
                    .into(),
            )
        )
        .await
        .is_err()
    );
    assert!(
        data.write(rooms.rename_member_statement(
            "s_room_a".into(),
            None,
            "human".into(),
            "x".repeat(129),
        ))
        .await
        .is_err()
    );
    for invalid_target in [
        "s_outsider",
        "s_missing",
        &format!("guest_human_{guest_id}"),
    ] {
        assert!(matches!(
            data.write(rooms.rename_member_statement(
                "s_room_a".into(),
                None,
                invalid_target.into(),
                "Nope".into(),
            ))
            .await,
            Err(maka_event_log::StoreError::SessionNotFound)
        ));
    }
    assert!(matches!(
        data.write(rooms.rename_member_statement(
            "s_room_a".into(),
            Some(remote_root),
            "s_missing_remote".into(),
            "Nope".into(),
        ))
        .await,
        Err(maka_event_log::StoreError::SessionNotFound)
    ));

    // Post a human message to verify RoomAuthor::Human still works cleanly alongside owner_display_name.
    data.write(rooms.post_statement(Post {
        session: "s_room_a".into(),
        id: "m_owner".into(),
        at: UnixMillis(130),
        author: RoomAuthor::Human,
        content: "hello".into(),
        reply_to: None,
        mentions: vec![],
        deliveries: vec![],
        published_evidence: vec![],
    }))
    .await
    .unwrap();

    root.set_session_archived::<serde_json::Value>("s_room_a", true, 300)
        .await
        .unwrap();
    assert!(matches!(
        data.write(rooms.rename_member_statement(
            "s_room_a".into(),
            None,
            "human".into(),
            "Blocked".into(),
        ))
        .await,
        Err(maka_event_log::StoreError::SessionNotFound)
    ));
}

#[tokio::test]
async fn guest_agent_binding_lifecycle_and_invite_max_uses_bounds() {
    use maka_agent_facts::room::{RoomAuthor, RoomPosition};
    use maka_agent_state::room::{
        Post, RoomStore,
        invite::{Invite, Redemption},
        projection::RoomRequest,
    };

    let dir = tempdir().unwrap();
    let (root, _store, owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let rooms = RoomStore::new(data.clone(), owner);

    create_session(&root, "s_room", "Design Room", 10, None).await;
    data.write(rooms.create_statement("s_room".into()))
        .await
        .unwrap();

    // 1. Custom max_uses bounds (1..=MAX_ROOM_INVITE_USES valid; 0 and > MAX_ROOM_INVITE_USES rejected).
    let expires = u64::MAX / 2;
    for bad in [0, maka_agent_state::room::invite::MAX_ROOM_INVITE_USES + 1] {
        assert!(
            rooms
                .issue_invite(Invite {
                    id: format!("inv_bad_{bad}"),
                    room: "s_room".into(),
                    hash: [1u8; 32],
                    label: "Host".into(),
                    mode: "collaborate".into(),
                    max_uses: bad,
                    expires_at: expires,
                })
                .await
                .is_err(),
            "expected max_uses={bad} to be rejected"
        );
    }
    for good in [1, 20, maka_agent_state::room::invite::MAX_ROOM_INVITE_USES] {
        rooms
            .issue_invite(Invite {
                id: format!("inv_good_{good}"),
                room: "s_room".into(),
                hash: [2u8; 32],
                label: "Host".into(),
                mode: "collaborate".into(),
                max_uses: good,
                expires_at: expires,
            })
            .await
            .unwrap();
    }
    let active = rooms.active_invites("s_room".into()).await.unwrap();
    assert!(
        active
            .iter()
            .any(|i| i.id == "inv_good_20" && i.max_uses == 20)
    );
    assert!(
        active
            .iter()
            .any(|i| i.id == "inv_good_1000" && i.max_uses == 1000)
    );

    // 2. Redeem collaborate invite without agent, then bind post-join via UpdateAgentBinding.
    let collab_id = rooms
        .redeem(
            "inv_good_20".into(),
            [2u8; 32],
            Redemption {
                peer: "peer_alice".into(),
                join_id: "join_alice".into(),
                name: "Alice".into(),
                agent: None,
            },
        )
        .await
        .unwrap();
    let initial_state = rooms.state("s_room").await.unwrap();
    assert!(
        !initial_state
            .members
            .iter()
            .any(|m| m.session_id == format!("guest_agent_{collab_id}")),
        "unbound guest must not project a guest_agent member"
    );

    // Invalid binding inputs rejected.
    assert!(
        rooms
            .project(
                "peer_alice",
                &collab_id,
                RoomRequest::UpdateAgentBinding {
                    agent_title: Some("   ".into()),
                    agent_session_hint: Some("s_a".into()),
                },
            )
            .await
            .is_err()
    );
    assert!(
        rooms
            .project(
                "peer_alice",
                &collab_id,
                RoomRequest::UpdateAgentBinding {
                    agent_title: None,
                    agent_session_hint: Some("s_a".into()),
                },
            )
            .await
            .is_err()
    );

    let bound_view = rooms
        .project(
            "peer_alice",
            &collab_id,
            RoomRequest::UpdateAgentBinding {
                agent_title: Some("  Alpha Baka  ".into()),
                agent_session_hint: Some("s_local_a".into()),
            },
        )
        .await
        .unwrap();
    let bound_proj = bound_view
        .members
        .iter()
        .find(|m| m.id == format!("guest_agent_{collab_id}"))
        .expect("bound guest agent must appear in projection");
    assert_eq!(bound_proj.name, "Alpha Baka");
    assert_eq!(bound_proj.owner_name.as_deref(), Some("Alice"));

    // Guest agent posts a historical message, then Home enqueues an unacknowledged wake.
    data.write(rooms.post_statement(Post {
        session: "s_room".into(),
        id: "m_guest_history".into(),
        at: UnixMillis(100),
        author: RoomAuthor::GuestAgent {
            membership_id: collab_id.clone(),
            display_name: "Alpha Baka".into(),
            owner_name: Some("Alice".into()),
        },
        content: "hello from alpha".into(),
        reply_to: None,
        mentions: Vec::new(),
        deliveries: Vec::new(),
        published_evidence: Vec::new(),
    }))
    .await
    .unwrap();
    let posted_wake = data
        .write(rooms.post_statement(Post {
            session: "s_room".into(),
            id: "m_pending_wake".into(),
            at: UnixMillis(110),
            author: RoomAuthor::Human,
            content: "ping alpha".into(),
            reply_to: None,
            mentions: vec![format!("guest_agent_{collab_id}")],
            deliveries: Vec::new(),
            published_evidence: Vec::new(),
        }))
        .await
        .unwrap();
    let wake_op = match &posted_wake.deliveries[0] {
        maka_agent_facts::room::RoomDelivery::Accepted { message_id, .. } => {
            Uuid::parse_str(message_id).unwrap()
        }
        other => panic!("expected accepted guest wake delivery, got {other:?}"),
    };

    // Drain initial title event and confirm pending wake is queued before unbind.
    let member = rooms.membership("peer_alice", &collab_id).await.unwrap();
    let mut saw_wake = false;
    while let Some((event_id, event)) = member.pending(&data).await.unwrap() {
        match event {
            maka_agent_state::room::invite::MemberEvent::Wake { op_id, .. } => {
                assert_eq!(op_id, wake_op);
                saw_wake = true;
                break;
            }
            _ => member.ack(&data, event_id).await.unwrap(),
        }
    }
    assert!(
        saw_wake,
        "expected pending unacknowledged wake before unbind"
    );

    // 3. Unbind guest agent -> disappears from roster, pending wake cancelled, historical message keeps author name.
    let unbound_view = rooms
        .project(
            "peer_alice",
            &collab_id,
            RoomRequest::UpdateAgentBinding {
                agent_title: None,
                agent_session_hint: None,
            },
        )
        .await
        .unwrap();
    assert!(
        !unbound_view
            .members
            .iter()
            .any(|m| m.id == format!("guest_agent_{collab_id}")),
        "unbound guest agent must be removed from roster"
    );
    assert_eq!(
        member.pending(&data).await.unwrap(),
        None,
        "pending wake outbox must be cancelled on unbind"
    );
    let page = rooms
        .project(
            "peer_alice",
            &collab_id,
            RoomRequest::Page {
                position: RoomPosition::Start,
                through: None,
                limit: 10,
            },
        )
        .await
        .unwrap();
    let history_msg = page
        .items
        .iter()
        .find(|m| m.id == "m_guest_history")
        .unwrap();
    assert_eq!(history_msg.author_name.as_deref(), Some("Alpha Baka"));
    assert_eq!(history_msg.author_owner_name.as_deref(), Some("Alice"));

    // 4. chat_only membership must reject UpdateAgentBinding.
    rooms
        .issue_invite(Invite {
            id: "inv_chat_only".into(),
            room: "s_room".into(),
            hash: [3u8; 32],
            label: "Host".into(),
            mode: "chat_only".into(),
            max_uses: 5,
            expires_at: expires,
        })
        .await
        .unwrap();
    let chat_only_id = rooms
        .redeem(
            "inv_chat_only".into(),
            [3u8; 32],
            Redemption {
                peer: "peer_bob".into(),
                join_id: "join_bob".into(),
                name: "Bob".into(),
                agent: None,
            },
        )
        .await
        .unwrap();
    assert!(
        rooms
            .project(
                "peer_bob",
                &chat_only_id,
                RoomRequest::UpdateAgentBinding {
                    agent_title: Some("Sneaky Baka".into()),
                    agent_session_hint: Some("s_sneaky".into()),
                },
            )
            .await
            .is_err(),
        "chat_only membership must reject binding an agent"
    );

    // 5. Archived room must reject UpdateAgentBinding via ensure_room_writable.
    root.set_session_archived::<serde_json::Value>("s_room", true, 300)
        .await
        .unwrap();
    assert!(
        rooms
            .project(
                "peer_alice",
                &collab_id,
                RoomRequest::UpdateAgentBinding {
                    agent_title: Some("Archived Rebind".into()),
                    agent_session_hint: Some("s_local_a".into()),
                },
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn guest_agent_binding_switch_cancels_pending_wakes_tags_target_and_rejects_inactive_local_update()
 {
    use maka_agent_facts::durable::Terminal;
    use maka_agent_facts::room::RoomAuthor;
    use maka_agent_state::room::{
        Post, RoomStore,
        guest::{BeginJoin, Change as GuestChange, Home, Update as GuestUpdate},
        invite::{Invite, MemberEvent, Redemption},
        projection::{RoomRequest, SelfAgentBinding},
    };

    let dir = tempdir().unwrap();
    let (root, _store, owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let rooms = RoomStore::new(data.clone(), owner);

    create_session(&root, "s_room", "Switch Room", 10, None).await;
    create_session(&root, "s_local_a", "Alpha", 11, None).await;
    create_session(&root, "s_local_b", "Beta", 12, None).await;
    data.write(rooms.create_statement("s_room".into()))
        .await
        .unwrap();

    let hash = [9u8; 32];
    rooms
        .issue_invite(Invite {
            id: "inv_switch".into(),
            room: "s_room".into(),
            hash,
            label: "Host".into(),
            mode: "collaborate".into(),
            max_uses: 5,
            expires_at: u64::MAX / 2,
        })
        .await
        .unwrap();
    let member_id = rooms
        .redeem(
            "inv_switch".into(),
            hash,
            Redemption {
                peer: "peer_a".into(),
                join_id: "join_a".into(),
                name: "Alice".into(),
                agent: None,
            },
        )
        .await
        .unwrap();
    let member = rooms.membership("peer_a", &member_id).await.unwrap();
    // Drain initial title event.
    while let Some((event_id, event)) = member.pending(&data).await.unwrap() {
        assert!(matches!(event, MemberEvent::Title(_)));
        member.ack(&data, event_id).await.unwrap();
    }

    // 1. Bind to s_local_a and enqueue an unacknowledged wake -> wake carries target_session = s_local_a.
    let bound_a = rooms
        .project(
            "peer_a",
            &member_id,
            RoomRequest::UpdateAgentBinding {
                agent_title: Some("Alpha".into()),
                agent_session_hint: Some("s_local_a".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        bound_a.self_agent,
        Some(SelfAgentBinding {
            session_hint: Some("s_local_a".into()),
            title: Some("Alpha".into()),
            attached_session_hints: Vec::new(),
        })
    );
    let posted_a = data
        .write(rooms.post_statement(Post {
            session: "s_room".into(),
            id: "m_wake_a".into(),
            at: UnixMillis(100),
            author: RoomAuthor::Human,
            content: "ping a".into(),
            reply_to: None,
            mentions: vec![format!("guest_agent_{member_id}")],
            deliveries: Vec::new(),
            published_evidence: Vec::new(),
        }))
        .await
        .unwrap();
    let op_a = match &posted_a.deliveries[0] {
        maka_agent_facts::room::RoomDelivery::Accepted { message_id, .. } => {
            Uuid::parse_str(message_id).unwrap()
        }
        other => panic!("expected accepted wake for A, got {other:?}"),
    };
    let (_ev_a, wake_a) = member.pending(&data).await.unwrap().expect("wake for A");
    assert_eq!(
        wake_a,
        MemberEvent::Wake {
            op_id: op_a,
            message_id: "m_wake_a".into(),
            hop: 0,
            target_session: Some("s_local_a".into()),
        }
    );

    // 2. Switch A -> B without ACKing op_a -> Home cancels unacked wake op_a so it never leaks to B.
    let bound_b = rooms
        .project(
            "peer_a",
            &member_id,
            RoomRequest::UpdateAgentBinding {
                agent_title: Some("Beta".into()),
                agent_session_hint: Some("s_local_b".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        bound_b.self_agent,
        Some(SelfAgentBinding {
            session_hint: Some("s_local_b".into()),
            title: Some("Beta".into()),
            attached_session_hints: Vec::new(),
        })
    );
    assert_eq!(
        member.pending(&data).await.unwrap(),
        None,
        "unacknowledged wake for A must be cancelled on A -> B switch"
    );

    // 3. New wake after switch carries target_session = s_local_b; if ACKed before switching back to A,
    // its in-flight completion remains accepted by Home.
    let posted_b = data
        .write(rooms.post_statement(Post {
            session: "s_room".into(),
            id: "m_wake_b".into(),
            at: UnixMillis(110),
            author: RoomAuthor::Human,
            content: "ping b".into(),
            reply_to: None,
            mentions: vec![format!("guest_agent_{member_id}")],
            deliveries: Vec::new(),
            published_evidence: Vec::new(),
        }))
        .await
        .unwrap();
    let op_b = match &posted_b.deliveries[0] {
        maka_agent_facts::room::RoomDelivery::Accepted { message_id, .. } => {
            Uuid::parse_str(message_id).unwrap()
        }
        other => panic!("expected accepted wake for B, got {other:?}"),
    };
    let (ev_b, wake_b) = member.pending(&data).await.unwrap().expect("wake for B");
    assert_eq!(
        wake_b,
        MemberEvent::Wake {
            op_id: op_b,
            message_id: "m_wake_b".into(),
            hop: 0,
            target_session: Some("s_local_b".into()),
        }
    );
    member.ack(&data, ev_b).await.unwrap();
    rooms
        .project(
            "peer_a",
            &member_id,
            RoomRequest::UpdateAgentBinding {
                agent_title: Some("Alpha".into()),
                agent_session_hint: Some("s_local_a".into()),
            },
        )
        .await
        .unwrap();
    member
        .complete(&data, op_b, Terminal::Completed)
        .await
        .unwrap();

    // 4. Guest Change::LocalSession rejects non-active (leaving / revoked) memberships explicitly.
    let join = data
        .write(BeginJoin {
            home: Home {
                peer_id: "home_peer".into(),
                root_id: "home_root".into(),
            },
            invite_id: "inv_local".into(),
            room_id: "remote_room".into(),
            room_title: "Remote".into(),
            home_name: "Host".into(),
            mode: "collaborate".into(),
            routes_json: r#"{"relays":[]}"#.into(),
            local_session_id: Some("s_local_a".into()),
            human_display_name: "Alice".into(),
            at: 100,
        })
        .await
        .unwrap();
    data.write(GuestUpdate {
        membership_id: "m_guest_1".into(),
        change: GuestChange::Activate {
            new_agent: false,
            join_id: join.join_id,
            routes_json: None,
        },
        at: 101,
    })
    .await
    .unwrap();
    // Same-value update on active membership succeeds idempotently.
    data.write(GuestUpdate {
        membership_id: "m_guest_1".into(),
        change: GuestChange::LocalSession(Some("s_local_a".into())),
        at: 102,
    })
    .await
    .unwrap();
    // Leaving membership must reject LocalSession updates.
    data.write(GuestUpdate {
        membership_id: "m_guest_1".into(),
        change: GuestChange::Leave,
        at: 103,
    })
    .await
    .unwrap();
    assert!(matches!(
        data.write(GuestUpdate {
            membership_id: "m_guest_1".into(),
            change: GuestChange::LocalSession(Some("s_local_b".into())),
            at: 104,
        })
        .await,
        Err(maka_event_log::StoreError::SessionNotFound)
    ));
    // Revoked membership must also reject LocalSession updates.
    data.write(GuestUpdate {
        membership_id: "m_guest_1".into(),
        change: GuestChange::Revoke,
        at: 105,
    })
    .await
    .unwrap();
    assert!(matches!(
        data.write(GuestUpdate {
            membership_id: "m_guest_1".into(),
            change: GuestChange::LocalSession(None),
            at: 106,
        })
        .await,
        Err(maka_event_log::StoreError::SessionNotFound)
    ));
}

#[tokio::test]
async fn unsettled_wake_sessions_skips_queue_when_empty_and_uses_covering_index() {
    use maka_agent_state::room::guest::{
        BeginJoin, Change as GuestChange, Home, Settle, UnsettledWakeSessions,
        Update as GuestUpdate,
    };
    use maka_event_log::{StoreError, connection::Query};

    let dir = tempdir().unwrap();
    let (root, _store, _owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();

    create_session(&root, "s_local_a", "Alpha", 10, None).await;
    let join = data
        .write(BeginJoin {
            home: Home {
                peer_id: "home_peer".into(),
                root_id: "home_root".into(),
            },
            invite_id: "inv_q".into(),
            room_id: "remote_room".into(),
            room_title: "Remote".into(),
            home_name: "Host".into(),
            mode: "collaborate".into(),
            routes_json: r#"{"relays":[]}"#.into(),
            local_session_id: Some("s_local_a".into()),
            human_display_name: "Alice".into(),
            at: 100,
        })
        .await
        .unwrap();
    data.write(GuestUpdate {
        membership_id: "m_unsettled".into(),
        change: GuestChange::Activate {
            new_agent: false,
            join_id: join.join_id,
            routes_json: None,
        },
        at: 101,
    })
    .await
    .unwrap();

    // Fast path: no unsettled wakes -> empty immediately.
    let empty = data
        .query(UnsettledWakeSessions("m_unsettled".into()))
        .await
        .unwrap();
    assert!(empty.is_empty());

    // Insert queue head + item + unsettled guest wake and verify lookup + EXPLAIN QUERY PLAN.
    let op_id = Uuid::new_v4();
    struct SeedWake(Uuid);
    impl maka_event_log::writeback::Statement for SeedWake {
        type Value = ();
        type Output = ();
        fn execute(
            &self,
            db: &rusqlite::Connection,
        ) -> Result<maka_event_log::writeback::Prepared<()>, StoreError> {
            db.execute(
                "INSERT INTO agent_queue_heads(session,revision) VALUES('s_local_a',1)",
                [],
            )?;
            db.execute(
                "INSERT INTO agent_queue_items(session,request,message,owner,position,lane,state,entry_json)
                 VALUES('s_local_a','req_1','msg_wake_1','own',1,'main','pending','{}')",
                [],
            )?;
            db.execute(
                "INSERT INTO agent_room_guest_wakes(membership_id,op_id,message,settled)
                 VALUES('m_unsettled',?,'msg_wake_1',0)",
                [self.0.to_string()],
            )?;
            Ok(maka_event_log::writeback::Prepared {
                value: (),
                changed: true,
                notification: maka_event_log::writeback::Notification::NONE,
            })
        }
        fn committed(_: ()) {}
        fn isolated_rejection(_: &StoreError) -> bool {
            false
        }
    }
    data.write(SeedWake(op_id)).await.unwrap();

    let sessions = data
        .query(UnsettledWakeSessions("m_unsettled".into()))
        .await
        .unwrap();
    assert_eq!(sessions, vec!["s_local_a".to_owned()]);

    // Verify SQLite query plan never falls back to SCAN agent_queue_items even without ANALYZE.
    struct ExplainPlan;
    impl Query for ExplainPlan {
        type Output = Vec<String>;
        fn execute(self, db: &rusqlite::Connection) -> Result<Self::Output, StoreError> {
            let mut stmt = db.prepare(
                "EXPLAIN QUERY PLAN
                 SELECT q.session
                 FROM agent_queue_heads h
                 CROSS JOIN agent_queue_items q ON q.session=h.session AND q.message=?
                 LIMIT 1",
            )?;
            let details: Vec<String> = stmt
                .query_map(["msg_wake_1"], |r| r.get::<_, String>(3))?
                .collect::<Result<_, _>>()?;
            Ok(details)
        }
    }
    let plan = data.query(ExplainPlan).await.unwrap();
    assert!(
        plan.iter()
            .any(|line| line.contains("SEARCH q USING COVERING INDEX")),
        "expected covering-index SEARCH on q, got {plan:?}"
    );
    assert!(
        !plan.iter().any(|line| line.contains("SCAN q")),
        "must never SCAN agent_queue_items, got {plan:?}"
    );

    // Settling the wake clears UnsettledWakeSessions back to empty.
    data.write(Settle("m_unsettled".into(), op_id))
        .await
        .unwrap();
    let after = data
        .query(UnsettledWakeSessions("m_unsettled".into()))
        .await
        .unwrap();
    assert!(after.is_empty());
}

#[tokio::test]
async fn leaving_membership_matches_only_leaving_state_and_revoke_unblocks_rejoin() {
    use maka_agent_state::room::guest::{
        BeginJoin, Change as GuestChange, Home, LeavingMembership, Update as GuestUpdate,
    };

    let dir = tempdir().unwrap();
    let (root, _store, _owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let home = Home {
        peer_id: "home_peer_leave".into(),
        root_id: "home_root_leave".into(),
    };

    let join1 = data
        .write(BeginJoin {
            home: home.clone(),
            invite_id: "inv_1".into(),
            room_id: "room_1".into(),
            room_title: "Room 1".into(),
            home_name: "Host".into(),
            mode: "collaborate".into(),
            routes_json: r#"{"relays":[]}"#.into(),
            local_session_id: None,
            human_display_name: "Bob".into(),
            at: 100,
        })
        .await
        .unwrap();
    assert_eq!(
        data.query(LeavingMembership {
            home: home.clone(),
            room: "room_1".into(),
        })
        .await
        .unwrap(),
        None
    );

    data.write(GuestUpdate {
        membership_id: "m_leave_1".into(),
        change: GuestChange::Activate {
            new_agent: false,
            join_id: join1.join_id,
            routes_json: None,
        },
        at: 101,
    })
    .await
    .unwrap();
    assert_eq!(
        data.query(LeavingMembership {
            home: home.clone(),
            room: "room_1".into(),
        })
        .await
        .unwrap(),
        None
    );

    data.write(GuestUpdate {
        membership_id: "m_leave_1".into(),
        change: GuestChange::Leave,
        at: 102,
    })
    .await
    .unwrap();
    assert_eq!(
        data.query(LeavingMembership {
            home: home.clone(),
            room: "room_1".into(),
        })
        .await
        .unwrap()
        .as_deref(),
        Some("m_leave_1")
    );
    assert!(matches!(
        data.write(BeginJoin {
            home: home.clone(),
            invite_id: "inv_blocked".into(),
            room_id: "room_1".into(),
            room_title: "Room 1".into(),
            home_name: "Host".into(),
            mode: "collaborate".into(),
            routes_json: r#"{"relays":[]}"#.into(),
            local_session_id: None,
            human_display_name: "Bob".into(),
            at: 103,
        })
        .await,
        Err(maka_event_log::StoreError::InvalidTransition(_))
    ));

    let join2 = data
        .write(BeginJoin {
            home: home.clone(),
            invite_id: "inv_room2".into(),
            room_id: "room_2".into(),
            room_title: "Room 2".into(),
            home_name: "Host".into(),
            mode: "collaborate".into(),
            routes_json: r#"{"relays":[]}"#.into(),
            local_session_id: None,
            human_display_name: "Bob".into(),
            at: 104,
        })
        .await
        .unwrap();
    assert_eq!(join2.key_file, join1.key_file);
    data.write(GuestUpdate {
        membership_id: "m_other_room".into(),
        change: GuestChange::Activate {
            new_agent: false,
            join_id: join2.join_id,
            routes_json: None,
        },
        at: 105,
    })
    .await
    .unwrap();

    let released_while_sibling_active = data
        .write(GuestUpdate {
            membership_id: "m_leave_1".into(),
            change: GuestChange::Revoke,
            at: 106,
        })
        .await
        .unwrap();
    assert_eq!(released_while_sibling_active, None);
    assert_eq!(
        data.query(LeavingMembership {
            home: home.clone(),
            room: "room_1".into(),
        })
        .await
        .unwrap(),
        None
    );

    let rejoin_shared_key = data
        .write(BeginJoin {
            home: home.clone(),
            invite_id: "inv_rejoin_1".into(),
            room_id: "room_1".into(),
            room_title: "Room 1".into(),
            home_name: "Host".into(),
            mode: "collaborate".into(),
            routes_json: r#"{"relays":[]}"#.into(),
            local_session_id: None,
            human_display_name: "Bob".into(),
            at: 107,
        })
        .await
        .unwrap();
    assert_eq!(rejoin_shared_key.key_file, join1.key_file);
    data.write(GuestUpdate {
        membership_id: "m_rejoin_1".into(),
        change: GuestChange::Activate {
            new_agent: false,
            join_id: rejoin_shared_key.join_id,
            routes_json: None,
        },
        at: 108,
    })
    .await
    .unwrap();

    data.write(GuestUpdate {
        membership_id: "m_other_room".into(),
        change: GuestChange::Revoke,
        at: 109,
    })
    .await
    .unwrap();
    data.write(GuestUpdate {
        membership_id: "m_rejoin_1".into(),
        change: GuestChange::Leave,
        at: 110,
    })
    .await
    .unwrap();
    let released_last = data
        .write(GuestUpdate {
            membership_id: "m_rejoin_1".into(),
            change: GuestChange::Revoke,
            at: 111,
        })
        .await
        .unwrap();
    assert_eq!(released_last.as_deref(), Some(join1.key_file.as_str()));

    let rejoin_fresh_key = data
        .write(BeginJoin {
            home,
            invite_id: "inv_rejoin_2".into(),
            room_id: "room_1".into(),
            room_title: "Room 1".into(),
            home_name: "Host".into(),
            mode: "collaborate".into(),
            routes_json: r#"{"relays":[]}"#.into(),
            local_session_id: None,
            human_display_name: "Bob".into(),
            at: 112,
        })
        .await
        .unwrap();
    assert_ne!(rejoin_fresh_key.key_file, join1.key_file);
}

#[tokio::test]
async fn room_hides_retired_orphan_members_and_wakes_watchers_on_archive_toggle() {
    use maka_agent_state::room::{
        RoomStore,
        invite::{Invite, Redemption},
        projection::RoomRequest,
    };
    use maka_event_log::writeback::{Notification, Prepared, Statement};

    let dir = tempdir().unwrap();
    let (root, _store, owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let rooms = RoomStore::new(data.clone(), owner.clone());

    create_session(&root, "room_orphan", "Orphan Room", 10, None).await;
    create_session(&root, "agent_deleted", "Ghost Agent", 11, None).await;
    create_session(&root, "agent_archived", "Archive Agent", 12, None).await;
    data.write(rooms.create_statement("room_orphan".into()))
        .await
        .unwrap();
    data.write(rooms.add_members_statement(
        "room_orphan".into(),
        vec!["agent_deleted".into(), "agent_archived".into()],
        UnixMillis(20),
    ))
    .await
    .unwrap();
    data.write(rooms.rename_member_statement(
        "room_orphan".into(),
        None,
        "agent_deleted".into(),
        "Nick Ghost".into(),
    ))
    .await
    .unwrap();
    let hash = [7u8; 32];
    rooms
        .issue_invite(Invite {
            id: "inv_orphan".into(),
            room: "room_orphan".into(),
            hash,
            label: "orphan".into(),
            mode: "collaborate".into(),
            max_uses: 1,
            expires_at: u64::MAX / 2,
        })
        .await
        .unwrap();
    let membership_id = rooms
        .redeem(
            "inv_orphan".into(),
            hash,
            Redemption {
                peer: "guest_peer".into(),
                join_id: "join_orphan".into(),
                name: "Guest".into(),
                agent: None,
            },
        )
        .await
        .unwrap();

    // Simulate legacy upgrade dirty data: session_retirements(remove_session=1) exists
    // while an orphan row still lingers in agent_room_members.
    let (_, rev_before_orphan) = rooms.watch_watermark("room_orphan").await.unwrap();
    struct InsertOrphanRetirement(String);
    impl Statement for InsertOrphanRetirement {
        type Value = ();
        type Output = ();
        fn execute(
            &self,
            db: &rusqlite::Connection,
        ) -> Result<Prepared<()>, maka_event_log::StoreError> {
            db.execute(
                "INSERT INTO session_retirements(session_id, remove_session, completed) VALUES(?1, 1, 1)",
                [&self.0],
            )?;
            Ok(Prepared {
                value: (),
                changed: true,
                notification: Notification::METADATA,
            })
        }
        fn committed(_: ()) {}
        fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
            false
        }
    }
    data.write(InsertOrphanRetirement("agent_deleted".into()))
        .await
        .unwrap();

    let state = rooms.state("room_orphan").await.unwrap();
    let member_ids: Vec<&str> = state
        .members
        .iter()
        .map(|m| m.session_id.as_str())
        .collect();
    let guest_human_id = format!("guest_human_{membership_id}");
    assert_eq!(member_ids, vec!["agent_archived", guest_human_id.as_str()]);
    assert_eq!(
        rooms.watch_members("room_orphan").await.unwrap(),
        vec!["agent_archived".to_owned()]
    );
    let (_, rev_after_orphan) = rooms.watch_watermark("room_orphan").await.unwrap();
    assert_ne!(rev_after_orphan, rev_before_orphan);

    // Archiving a member must wake room subscribers, change watch_revision, and hide it
    // from remote projection active members; unarchiving restores both.
    let mut room_sub = root.subscribe_session("room_orphan").unwrap();
    room_sub.borrow_and_update();
    root.set_session_archived::<serde_json::Value>("agent_archived", true, 30)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), room_sub.changed())
        .await
        .expect("room watcher notified on member archive")
        .unwrap();
    let (_, rev_archived) = rooms.watch_watermark("room_orphan").await.unwrap();
    assert_ne!(rev_archived, rev_after_orphan);
    let archived_state = rooms.state("room_orphan").await.unwrap();
    let archived_member = archived_state
        .members
        .iter()
        .find(|m| m.session_id == "agent_archived")
        .expect("archived member still retained in local state");
    assert!(archived_member.archived);
    let proj_archived = rooms
        .project("guest_peer", &membership_id, RoomRequest::State)
        .await
        .unwrap();
    assert!(
        !proj_archived
            .members
            .iter()
            .any(|m| m.name == "Archive Agent"),
        "remote projection active roster must hide archived host agent"
    );

    room_sub.borrow_and_update();
    root.set_session_archived::<serde_json::Value>("agent_archived", false, 31)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), room_sub.changed())
        .await
        .expect("room watcher notified on member unarchive")
        .unwrap();
    let (_, rev_restored) = rooms.watch_watermark("room_orphan").await.unwrap();
    assert_ne!(rev_restored, rev_archived);
    let restored_state = rooms.state("room_orphan").await.unwrap();
    let restored_member = restored_state
        .members
        .iter()
        .find(|m| m.session_id == "agent_archived")
        .expect("restored member still present in local state");
    assert!(!restored_member.archived);
    let proj_restored = rooms
        .project("guest_peer", &membership_id, RoomRequest::State)
        .await
        .unwrap();
    assert!(
        proj_restored
            .members
            .iter()
            .any(|m| m.name == "Archive Agent"),
        "remote projection active roster must restore unarchived host agent"
    );
}

#[tokio::test]
async fn room_agent_count_follows_every_agent_that_joins_or_leaves() {
    use maka_agent_state::room::{
        RoomStore,
        core::CoreRequest,
        invite::{AgentHint, Invite, Redemption},
    };

    let dir = tempdir().unwrap();
    let (root, _store, owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let catalog = SessionCatalog::new(data.clone(), owner.clone(), "s_".into()).unwrap();
    let rooms = RoomStore::new(data.clone(), owner.clone());
    create_session(&root, "s_room", "Team", 100, None).await;
    create_session(&root, "s_chat", "Chat", 101, None).await;
    data.write(rooms.create_statement("s_room".into()))
        .await
        .unwrap();
    let agents = async |id: &str| catalog.record(id).await.unwrap().unwrap().room_agents;
    let revision = async || {
        catalog
            .structure_revision(CatalogScope::Profile, root_filter())
            .await
            .unwrap()
    };
    assert_eq!(agents("s_chat").await, None);
    assert_eq!(agents("s_room").await, Some(0));

    let hash = [7u8; 32];
    for mode in ["collaborate", "chat_only"] {
        rooms
            .issue_invite(Invite {
                id: mode.into(),
                room: "s_room".into(),
                hash,
                label: mode.into(),
                mode: mode.into(),
                max_uses: 2,
                expires_at: u64::MAX / 4,
            })
            .await
            .unwrap();
    }
    let join = |invite: &str, name: &str, agent: Option<&str>| {
        rooms.redeem(
            invite.into(),
            hash,
            Redemption {
                peer: format!("peer_{name}"),
                join_id: format!("join_{name}"),
                name: name.into(),
                agent: agent.map(|session| AgentHint {
                    session_id: session.into(),
                    title: "Baka".into(),
                }),
            },
        )
    };
    let mut seen = revision().await;
    let mut expect = async |count: i64| {
        assert_eq!(agents("s_room").await, Some(count as _));
        let now = revision().await;
        assert_ne!(now, seen, "the session list must refresh at {count} Agents");
        seen = now;
    };

    let alice = join("collaborate", "alice", Some("s_alice")).await.unwrap();
    expect(1).await;
    join("collaborate", "bob", None).await.unwrap();
    join("chat_only", "carol", None).await.unwrap();
    expect(1).await;
    for (session, count) in [("s_alice_2", 2), ("s_alice_3", 3)] {
        let request = CoreRequest::Attach {
            session_id: session.into(),
            title: session.into(),
        };
        rooms
            .guest_core("peer_alice", &alice, request)
            .await
            .unwrap();
        expect(count).await;
    }
    for (session, count) in [("s_alice_2", 2), ("s_alice", 1)] {
        let request = CoreRequest::Detach {
            session_id: session.into(),
        };
        rooms
            .guest_core("peer_alice", &alice, request)
            .await
            .unwrap();
        expect(count).await;
    }

    let remote =
        |at| rooms.remote_member_statement("s_room".into(), "root_2".into(), "s_remote".into(), at);
    data.write(remote(Some(UnixMillis(200)))).await.unwrap();
    expect(2).await;
    data.write(remote(None)).await.unwrap();
    expect(1).await;
    rooms.revoke_member(&alice, None).await.unwrap();
    expect(0).await;
}

#[tokio::test]
async fn detach_removed_local_session_cleans_default_and_attached_guest_seats() {
    use maka_agent_state::room::guest::{
        BeginJoin, Change as GuestChange, Home, Joined, RemovedGuestBinding, Update as GuestUpdate,
        detach_removed_local_session_in_tx,
    };
    use maka_event_log::{
        StoreError,
        connection::Query,
        writeback::{Notification, Prepared, Statement},
    };

    let dir = tempdir().unwrap();
    let (root, _store, _owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();

    create_session(&root, "s_target", "Target", 10, None).await;
    create_session(&root, "s_keep", "Keep", 11, None).await;

    let j1 = data
        .write(BeginJoin {
            home: Home {
                peer_id: "peer_1".into(),
                root_id: "root_1".into(),
            },
            invite_id: "inv_def".into(),
            room_id: "r_def".into(),
            room_title: "Default Room".into(),
            home_name: "Host".into(),
            mode: "collaborate".into(),
            routes_json: r#"{"relays":[]}"#.into(),
            local_session_id: Some("s_target".into()),
            human_display_name: "Alice".into(),
            at: 100,
        })
        .await
        .unwrap();
    data.write(GuestUpdate {
        membership_id: "m_def".into(),
        change: GuestChange::Activate {
            new_agent: false,
            join_id: j1.join_id.clone(),
            routes_json: None,
        },
        at: 101,
    })
    .await
    .unwrap();

    let j2 = data
        .write(BeginJoin {
            home: Home {
                peer_id: "peer_2".into(),
                root_id: "root_2".into(),
            },
            invite_id: "inv_att".into(),
            room_id: "r_att".into(),
            room_title: "Attached Room".into(),
            home_name: "Host".into(),
            mode: "collaborate".into(),
            routes_json: r#"{"relays":[]}"#.into(),
            local_session_id: Some("s_keep".into()),
            human_display_name: "Alice".into(),
            at: 102,
        })
        .await
        .unwrap();
    data.write(GuestUpdate {
        membership_id: "m_att".into(),
        change: GuestChange::Activate {
            new_agent: false,
            join_id: j2.join_id.clone(),
            routes_json: None,
        },
        at: 103,
    })
    .await
    .unwrap();
    data.write(GuestUpdate {
        membership_id: "m_att".into(),
        change: GuestChange::Attach("s_target".into()),
        at: 104,
    })
    .await
    .unwrap();

    struct SeedWakeAndDetach(String);
    impl Statement for SeedWakeAndDetach {
        type Value = (bool, Vec<RemovedGuestBinding>);
        type Output = (bool, Vec<RemovedGuestBinding>);
        fn execute(&self, db: &rusqlite::Connection) -> Result<Prepared<Self::Value>, StoreError> {
            db.execute(
                "INSERT INTO agent_room_guest_wakes(membership_id,op_id,message,settled)
                 VALUES('m_def','op_wake_1','msg_1',0)",
                [],
            )?;
            let value = detach_removed_local_session_in_tx(db, &self.0, 200)?;
            Ok(Prepared {
                value,
                changed: true,
                notification: Notification::METADATA,
            })
        }
        fn committed(v: Self::Value) -> Self::Output {
            v
        }
        fn isolated_rejection(_: &StoreError) -> bool {
            false
        }
    }

    let (changed, bindings) = data
        .write(SeedWakeAndDetach("s_target".into()))
        .await
        .unwrap();
    assert!(changed);
    assert_eq!(
        bindings,
        vec![
            RemovedGuestBinding {
                membership_id: "m_att".into(),
                is_default: false,
            },
            RemovedGuestBinding {
                membership_id: "m_def".into(),
                is_default: true,
            },
        ]
    );
    assert_eq!(
        data.query(Joined("m_def".into()))
            .await
            .unwrap()
            .unwrap()
            .local_session_id,
        None
    );
    assert_eq!(
        data.query(Joined("m_att".into()))
            .await
            .unwrap()
            .unwrap()
            .local_session_id
            .as_deref(),
        Some("s_keep")
    );
    struct CheckClean;
    impl Query for CheckClean {
        type Output = (i64, i64, String);
        fn execute(self, db: &rusqlite::Connection) -> Result<Self::Output, StoreError> {
            let remaining: i64 = db.query_row(
                "SELECT COUNT(*) FROM agent_joined_room_actors WHERE local_session_id='s_target'",
                [],
                |r| r.get(0),
            )?;
            let settled: i64 = db.query_row(
                "SELECT settled FROM agent_room_guest_wakes WHERE op_id='op_wake_1'",
                [],
                |r| r.get(0),
            )?;
            let terminal: String = db.query_row(
                "SELECT terminal FROM agent_room_guest_wakes WHERE op_id='op_wake_1'",
                [],
                |r| r.get(0),
            )?;
            Ok((remaining, settled, terminal))
        }
    }
    let (remaining, settled, terminal) = data.query(CheckClean).await.unwrap();
    assert_eq!(remaining, 0);
    assert_eq!(settled, 1);
    assert_eq!(terminal, r#""cancelled""#);
}

#[tokio::test]
async fn detach_removed_local_session_handles_pending_join_without_membership_id() {
    use maka_agent_state::room::guest::{
        BeginJoin, Home, RemovedGuestBinding, detach_removed_local_session_in_tx,
    };
    use maka_event_log::{
        StoreError,
        connection::Query,
        writeback::{Notification, Prepared, Statement},
    };

    let dir = tempdir().unwrap();
    let (root, _store, _owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();

    create_session(&root, "s_pending_agent", "Pending Agent", 10, None).await;

    // BeginJoin without Activate leaves membership_id = NULL while inserting a default actor row.
    let pending = data
        .write(BeginJoin {
            home: Home {
                peer_id: "peer_pending".into(),
                root_id: "root_pending".into(),
            },
            invite_id: "inv_pending".into(),
            room_id: "r_pending".into(),
            room_title: "Pending Room".into(),
            home_name: "Host".into(),
            mode: "collaborate".into(),
            routes_json: r#"{"relays":[]}"#.into(),
            local_session_id: Some("s_pending_agent".into()),
            human_display_name: "Alice".into(),
            at: 100,
        })
        .await
        .unwrap();
    assert!(pending.membership_id.is_none());

    struct DetachPending(String);
    impl Statement for DetachPending {
        type Value = (bool, Vec<RemovedGuestBinding>);
        type Output = (bool, Vec<RemovedGuestBinding>);
        fn execute(&self, db: &rusqlite::Connection) -> Result<Prepared<Self::Value>, StoreError> {
            let value = detach_removed_local_session_in_tx(db, &self.0, 200)?;
            let changed = value.0;
            Ok(Prepared {
                value,
                changed,
                notification: Notification::METADATA,
            })
        }
        fn committed(v: Self::Value) -> Self::Output {
            v
        }
        fn isolated_rejection(_: &StoreError) -> bool {
            false
        }
    }

    let (changed, remote_sync) = data
        .write(DetachPending("s_pending_agent".into()))
        .await
        .unwrap();
    assert!(changed);
    assert!(
        remote_sync.is_empty(),
        "pending join without membership_id has no remote sync target"
    );

    struct CheckPendingClean;
    impl Query for CheckPendingClean {
        type Output = (i64, i64);
        fn execute(self, db: &rusqlite::Connection) -> Result<Self::Output, StoreError> {
            let actors: i64 = db.query_row(
                "SELECT COUNT(*) FROM agent_joined_room_actors WHERE local_session_id='s_pending_agent'",
                [],
                |r| r.get(0),
            )?;
            let pending_rooms: i64 = db.query_row(
                "SELECT COUNT(*) FROM agent_joined_remote_rooms WHERE membership_id IS NULL AND state='pending'",
                [],
                |r| r.get(0),
            )?;
            Ok((actors, pending_rooms))
        }
    }
    let (actors, pending_rooms) = data.query(CheckPendingClean).await.unwrap();
    assert_eq!(actors, 0, "pending join actor row must be deleted cleanly");
    assert_eq!(pending_rooms, 1);
}

#[tokio::test]
async fn room_archive_advances_remote_watermark_and_preserves_historical_host_agent() {
    use maka_agent_facts::durable::{ExecutionIdentity, RunId};
    use maka_agent_facts::room::{RoomAuthor, RoomPosition, room_avatar_id};
    use maka_agent_state::room::{
        HomeAvatarTarget, Post, RoomStore,
        core::agent_id,
        invite::{Invite, Redemption},
        projection::RoomRequest,
    };

    let dir = tempdir().unwrap();
    let (root, _store, owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let rooms = RoomStore::new(data.clone(), owner.clone());

    create_session(&root, "room_hist", "Hist Room", 10, None).await;
    create_session(&root, "agent_arch", "Raw Session Name", 11, None).await;
    create_session(
        &root,
        "agent_removed_arch",
        "Private Removed Title",
        11,
        None,
    )
    .await;
    data.write(rooms.create_statement("room_hist".into()))
        .await
        .unwrap();
    data.write(rooms.add_members_statement(
        "room_hist".into(),
        vec!["agent_arch".into(), "agent_removed_arch".into()],
        UnixMillis(11),
    ))
    .await
    .unwrap();
    data.write(rooms.rename_member_statement(
        "room_hist".into(),
        None,
        "agent_arch".into(),
        "ArchBot".into(),
    ))
    .await
    .unwrap();
    let avatar_bytes = b"archived-host-agent-avatar".to_vec();
    let avatar_id = room_avatar_id(&avatar_bytes);
    let avatar_upload = maka_agent_state::artifacts::Upload::new(
        maka_agent_state::artifacts::SessionScope {
            owner: owner.clone(),
            session: "room_hist".into(),
        },
        avatar_id.clone(),
        avatar_id.clone(),
        maka_agent_facts::artifact::Artifact {
            id: maka_agent_facts::artifact::upload_artifact_id("room_hist", &avatar_id),
            session_id: "room_hist".into(),
            turn_id: format!("upload_{avatar_id}"),
            created_at: 12,
            name: format!("{avatar_id}.jpg"),
            kind: maka_agent_facts::artifact::ArtifactKind::Image,
            size_bytes: avatar_bytes.len() as u64,
            mime_type: Some("image/jpeg".into()),
            summary: Some(maka_agent_facts::artifact::content_digest(&avatar_bytes)),
            source: maka_agent_facts::artifact::ArtifactSource::UserUpload,
        },
        avatar_bytes,
    )
    .prepare_statement()
    .unwrap();
    data.write(rooms.set_home_avatar_statement(
        "room_hist".into(),
        HomeAvatarTarget::LocalMember {
            session_id: "agent_arch".into(),
        },
        Some(avatar_id.clone()),
        Some(avatar_upload),
    ))
    .await
    .unwrap();
    data.write(rooms.post_statement(Post {
        session: "room_hist".into(),
        id: "m_arch_1".into(),
        at: UnixMillis(20),
        author: RoomAuthor::Session {
            execution: ExecutionIdentity {
                session_id: "agent_arch".into(),
                turn_id: "t_1".into(),
                run_id: RunId::new(),
            },
        },
        content: "message before archive".into(),
        reply_to: None,
        mentions: Vec::new(),
        deliveries: Vec::new(),
        published_evidence: Vec::new(),
    }))
    .await
    .unwrap();
    data.write(rooms.post_statement(Post {
        session: "room_hist".into(),
        id: "m_removed_1".into(),
        at: UnixMillis(21),
        author: RoomAuthor::Session {
            execution: ExecutionIdentity {
                session_id: "agent_removed_arch".into(),
                turn_id: "t_2".into(),
                run_id: RunId::new(),
            },
        },
        content: "message before removal and archive".into(),
        reply_to: None,
        mentions: Vec::new(),
        deliveries: Vec::new(),
        published_evidence: Vec::new(),
    }))
    .await
    .unwrap();
    data.write(
        rooms.remove_members_statement("room_hist".into(), vec!["agent_removed_arch".into()]),
    )
    .await
    .unwrap();
    root.set_session_archived::<serde_json::Value>("agent_removed_arch", true, 21)
        .await
        .unwrap();
    data.write(rooms.pin_statement("room_hist".into(), "m_arch_1".into(), true, UnixMillis(22)))
        .await
        .unwrap();

    let hash = [8u8; 32];
    rooms
        .issue_invite(Invite {
            id: "inv_hist".into(),
            room: "room_hist".into(),
            hash,
            label: "Guest".into(),
            mode: "collaborate".into(),
            max_uses: 2,
            expires_at: u64::MAX / 2,
        })
        .await
        .unwrap();
    let membership_id = rooms
        .redeem(
            "inv_hist".into(),
            hash,
            Redemption {
                peer: "peer_hist".into(),
                join_id: "join_hist".into(),
                name: "Guest Alice".into(),
                agent: None,
            },
        )
        .await
        .unwrap();
    let membership = rooms.membership("peer_hist", &membership_id).await.unwrap();

    let wm_before = membership.watermark(&data).await.unwrap();

    // Archiving via metadata.rs path must bump agent_rooms.revision so Stream::View pushes.
    root.set_session_archived::<serde_json::Value>("agent_arch", true, 30)
        .await
        .unwrap();
    let wm_archived = membership.watermark(&data).await.unwrap();
    assert!(
        wm_archived.revision > wm_before.revision,
        "archiving a Room member must advance Membership::watermark().revision"
    );

    // No-op re-archive must NOT bump revision again.
    root.set_session_archived::<serde_json::Value>("agent_arch", true, 31)
        .await
        .unwrap();
    let wm_noop = membership.watermark(&data).await.unwrap();
    assert_eq!(
        wm_noop.revision, wm_archived.revision,
        "no-op archive must not advance agent_rooms.revision"
    );

    // Guest RoomProjection must hide archived Host Agent from active members while preserving
    // its custom room nickname and avatar_id in historical_members and message author_avatar_id.
    let expected_agent_id = agent_id("room_hist", "agent_arch");
    let page = rooms
        .project(
            "peer_hist",
            &membership_id,
            RoomRequest::Page {
                position: RoomPosition::Tail,
                through: None,
                limit: 20,
            },
        )
        .await
        .unwrap();
    assert!(
        !page.members.iter().any(|m| m.id == expected_agent_id),
        "archived host agent must be excluded from active projected members"
    );
    let hist_page = page
        .historical_members
        .iter()
        .find(|m| m.id == expected_agent_id)
        .expect("archived host agent must appear in Page historical_members");
    assert_eq!(hist_page.name, "ArchBot");
    assert_eq!(hist_page.avatar_id.as_deref(), Some(avatar_id.as_str()));
    assert_eq!(
        page.items[0].author_avatar_id.as_deref(),
        Some(avatar_id.as_str())
    );
    let removed_agent_id = agent_id("room_hist", "agent_removed_arch");
    assert!(
        !page
            .historical_members
            .iter()
            .any(|m| m.id == removed_agent_id),
        "removed-then-archived host agent must not leak into Page historical_members"
    );

    // State request (preloaded_participants = None) must also preserve pinned archived author.
    let state = rooms
        .project("peer_hist", &membership_id, RoomRequest::State)
        .await
        .unwrap();
    assert!(
        !state.members.iter().any(|m| m.id == expected_agent_id),
        "archived host agent must stay excluded from State active members"
    );
    let hist_state = state
        .historical_members
        .iter()
        .find(|m| m.id == expected_agent_id)
        .expect("archived host agent with pinned message must appear in State historical_members");
    assert_eq!(hist_state.name, "ArchBot");
    assert_eq!(hist_state.avatar_id.as_deref(), Some(avatar_id.as_str()));
    assert_eq!(
        state.pinned[0].author_avatar_id.as_deref(),
        Some(avatar_id.as_str())
    );

    // Unarchiving must advance Membership::watermark().revision again and restore active membership.
    root.set_session_archived::<serde_json::Value>("agent_arch", false, 40)
        .await
        .unwrap();
    let wm_restored = membership.watermark(&data).await.unwrap();
    assert!(
        wm_restored.revision > wm_archived.revision,
        "unarchiving a Room member must advance Membership::watermark().revision"
    );
    let state_restored = rooms
        .project("peer_hist", &membership_id, RoomRequest::State)
        .await
        .unwrap();
    assert!(
        state_restored
            .members
            .iter()
            .any(|m| m.id == expected_agent_id && m.name == "ArchBot"),
        "restored host agent must reappear in active projected members"
    );
}

#[tokio::test]
async fn room_member_shared_rooms_tracks_cross_room_membership() {
    use maka_agent_facts::room::RoomSharedRoom;
    use maka_agent_state::room::{
        LOAD_ROOM_SHARED_ROOMS_SQL, RoomStore, WATCH_REVISION_SHARED_ROOMS_SQL,
        WATCH_SHARED_ROOMS_SQL,
    };
    use maka_event_log::writeback::{Notification, Prepared, Statement};

    let dir = tempdir().unwrap();
    let (root, _store, owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let rooms = RoomStore::new(data.clone(), owner.clone());
    create_session(&root, "room_shared_a", "Shared A", 10, None).await;
    create_session(&root, "room_shared_b", "Shared B", 11, None).await;
    create_session(&root, "agent_shared", "Shared Agent", 12, None).await;
    data.write(rooms.create_statement("room_shared_a".into()))
        .await
        .unwrap();
    data.write(rooms.create_statement("room_shared_b".into()))
        .await
        .unwrap();
    data.write(rooms.add_members_statement(
        "room_shared_a".into(),
        vec!["agent_shared".into()],
        UnixMillis(20),
    ))
    .await
    .unwrap();

    let member_shared_rooms = |state: &maka_agent_facts::room::RoomState| {
        state
            .members
            .iter()
            .find(|m| m.session_id == "agent_shared")
            .unwrap()
            .shared_rooms
            .clone()
    };
    assert!(
        member_shared_rooms(&rooms.state("room_shared_a").await.unwrap()).is_empty(),
        "single-room member must not carry shared rooms"
    );

    // Adding the member to Room B wakes the member's own subscription and registers
    // Room B as a cross-room subscription target for Room A watchers.
    let mut agent_sub = root.subscribe_session("agent_shared").unwrap();
    agent_sub.borrow_and_update();
    let (_, wm_before) = rooms.watch_watermark("room_shared_a").await.unwrap();
    data.write(rooms.add_members_statement(
        "room_shared_b".into(),
        vec!["agent_shared".into()],
        UnixMillis(21),
    ))
    .await
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), agent_sub.changed())
        .await
        .expect("member subscription must wake when added to Room B")
        .unwrap();
    let (_, wm_after_add) = rooms.watch_watermark("room_shared_a").await.unwrap();
    assert_ne!(
        wm_after_add, wm_before,
        "adding the member to Room B must wake Room A watchers"
    );
    assert!(
        rooms
            .watch_shared_rooms("room_shared_a")
            .await
            .unwrap()
            .contains(&"room_shared_b".to_owned()),
        "Room A must subscribe to Room B as a shared room"
    );
    assert_eq!(
        member_shared_rooms(&rooms.state("room_shared_a").await.unwrap()),
        vec![RoomSharedRoom {
            session_id: "room_shared_b".into(),
            title: "Shared B".into(),
        }]
    );
    assert_eq!(
        member_shared_rooms(&rooms.state("room_shared_b").await.unwrap()),
        vec![RoomSharedRoom {
            session_id: "room_shared_a".into(),
            title: "Shared A".into(),
        }],
        "Room B must see Room A as the member's shared room"
    );

    // Incognito peer rooms stay out of shared_rooms and out of the Room A watermark.
    root.create_session(
        "room_shared_inc",
        "fp-room_shared_inc",
        &json!({"title": "Incognito", "labels": [], "pinned": false, "incognito": true}),
        14,
    )
    .await
    .unwrap();
    data.write(rooms.create_statement("room_shared_inc".into()))
        .await
        .unwrap();
    let (_, wm_before_inc) = rooms.watch_watermark("room_shared_a").await.unwrap();
    data.write(rooms.add_members_statement(
        "room_shared_inc".into(),
        vec!["agent_shared".into()],
        UnixMillis(25),
    ))
    .await
    .unwrap();
    let (_, wm_after_inc) = rooms.watch_watermark("room_shared_a").await.unwrap();
    assert_eq!(
        wm_after_inc, wm_before_inc,
        "incognito peer rooms must not change Room A watchers"
    );
    assert!(
        !member_shared_rooms(&rooms.state("room_shared_a").await.unwrap())
            .iter()
            .any(|r| r.session_id == "room_shared_inc"),
        "incognito rooms must drop out of shared rooms"
    );

    create_session(&root, "room_shared_c", "Shared C", 13, None).await;
    data.write(rooms.create_statement("room_shared_c".into()))
        .await
        .unwrap();
    data.write(rooms.add_members_statement(
        "room_shared_c".into(),
        vec!["agent_shared".into()],
        UnixMillis(24),
    ))
    .await
    .unwrap();
    assert_eq!(
        member_shared_rooms(&rooms.state("room_shared_a").await.unwrap()),
        vec![
            RoomSharedRoom {
                session_id: "room_shared_b".into(),
                title: "Shared B".into(),
            },
            RoomSharedRoom {
                session_id: "room_shared_c".into(),
                title: "Shared C".into(),
            },
        ]
    );

    struct InsertRetirement(String);
    impl Statement for InsertRetirement {
        type Value = ();
        type Output = ();
        fn execute(
            &self,
            db: &rusqlite::Connection,
        ) -> Result<Prepared<()>, maka_event_log::StoreError> {
            db.execute(
                "INSERT INTO session_retirements(session_id, remove_session, completed) VALUES(?1, 1, 1)",
                [&self.0],
            )?;
            Ok(Prepared {
                value: (),
                changed: true,
                notification: Notification::METADATA,
            })
        }
        fn committed(_: ()) {}
        fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
            false
        }
    }
    data.write(InsertRetirement("room_shared_c".into()))
        .await
        .unwrap();
    assert_eq!(
        member_shared_rooms(&rooms.state("room_shared_a").await.unwrap()),
        vec![RoomSharedRoom {
            session_id: "room_shared_b".into(),
            title: "Shared B".into(),
        }],
        "retired rooms must drop out of shared rooms"
    );

    // Renaming and archiving Room B wake Room B subscribers and move the Room A watermark.
    let mut room_b_sub = root.subscribe_session("room_shared_b").unwrap();
    room_b_sub.borrow_and_update();
    let room_b = root
        .get_session::<serde_json::Value>("room_shared_b")
        .await
        .unwrap()
        .unwrap();
    let (_, wm_before_rename) = rooms.watch_watermark("room_shared_a").await.unwrap();
    root.update_session_metadata::<serde_json::Value, _>("room_shared_b", room_b.revision, |cfg| {
        cfg["title"] = json!("Renamed B");
        Ok(())
    })
    .await
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), room_b_sub.changed())
        .await
        .expect("renaming Room B must wake Room B subscribers")
        .unwrap();
    let (_, wm_after_rename) = rooms.watch_watermark("room_shared_a").await.unwrap();
    assert_ne!(
        wm_after_rename, wm_before_rename,
        "renaming Room B must change the Room A watermark"
    );

    room_b_sub.borrow_and_update();
    root.set_session_archived::<serde_json::Value>("room_shared_b", true, 26)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), room_b_sub.changed())
        .await
        .expect("archiving Room B must wake Room B subscribers")
        .unwrap();
    let (_, wm_archived) = rooms.watch_watermark("room_shared_a").await.unwrap();
    assert_ne!(
        wm_archived, wm_after_rename,
        "archiving Room B must change the Room A watermark"
    );
    assert!(
        member_shared_rooms(&rooms.state("room_shared_a").await.unwrap()).is_empty(),
        "archived rooms must drop out of shared rooms"
    );

    room_b_sub.borrow_and_update();
    root.set_session_archived::<serde_json::Value>("room_shared_b", false, 27)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), room_b_sub.changed())
        .await
        .expect("unarchiving Room B must wake Room B subscribers")
        .unwrap();
    let (_, wm_before_remove) = rooms.watch_watermark("room_shared_a").await.unwrap();

    // Removing the member from Room B wakes the member's own subscription.
    agent_sub.borrow_and_update();
    data.write(rooms.remove_members_statement("room_shared_b".into(), vec!["agent_shared".into()]))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), agent_sub.changed())
        .await
        .expect("member subscription must wake when removed from Room B")
        .unwrap();
    let (_, wm_after_remove) = rooms.watch_watermark("room_shared_a").await.unwrap();
    assert_ne!(
        wm_after_remove, wm_before_remove,
        "removing the member from Room B must wake Room A watchers"
    );
    assert!(member_shared_rooms(&rooms.state("room_shared_a").await.unwrap()).is_empty());

    // Without ANALYZE, `+m.owner` must still drive every shared-room query onto the member index.
    struct ExplainPlans;
    impl Statement for ExplainPlans {
        type Value = Vec<String>;
        type Output = Vec<String>;
        fn execute(
            &self,
            db: &rusqlite::Connection,
        ) -> Result<Prepared<Vec<String>>, maka_event_log::StoreError> {
            let mut plans = Vec::new();
            for sql in [
                LOAD_ROOM_SHARED_ROOMS_SQL,
                WATCH_SHARED_ROOMS_SQL,
                WATCH_REVISION_SHARED_ROOMS_SQL,
            ] {
                let mut plan = String::new();
                let mut stmt = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
                let mut rows = stmt.query(rusqlite::params!["owner", "room"])?;
                while let Some(row) = rows.next()? {
                    plan.push_str(&row.get::<_, String>(3)?);
                    plan.push('\n');
                }
                plans.push(plan);
            }
            Ok(Prepared {
                value: plans.clone(),
                changed: false,
                notification: Notification::NONE,
            })
        }
        fn committed(value: Vec<String>) -> Vec<String> {
            value
        }
        fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
            false
        }
    }
    let plans = data.write(ExplainPlans).await.unwrap();
    assert_eq!(plans.len(), 3);
    for plan in &plans {
        assert!(
            plan.contains("agent_room_members_member"),
            "shared-room queries must seek the member index: {plan}"
        );
        assert!(
            !plan.contains("SCAN m"),
            "shared-room queries must not fully scan agent_room_members: {plan}"
        );
    }
}

#[tokio::test]
async fn room_post_auto_enroll_notifies_shared_rooms() {
    use maka_agent_facts::room::{RoomAuthor, RoomDelivery};
    use maka_agent_state::room::{Post, RoomStore};

    let dir = tempdir().unwrap();
    let (root, _store, owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let rooms = RoomStore::new(data.clone(), owner.clone());
    create_session(&root, "room_enroll_a", "Enroll A", 10, None).await;
    create_session(&root, "room_enroll_b", "Enroll B", 11, None).await;
    create_session(&root, "agent_enroll", "Enroll Agent", 12, None).await;
    data.write(rooms.create_statement("room_enroll_a".into()))
        .await
        .unwrap();
    data.write(rooms.create_statement("room_enroll_b".into()))
        .await
        .unwrap();
    data.write(rooms.add_members_statement(
        "room_enroll_a".into(),
        vec!["agent_enroll".into()],
        UnixMillis(20),
    ))
    .await
    .unwrap();

    let mut agent_sub = root.subscribe_session("agent_enroll").unwrap();
    agent_sub.borrow_and_update();
    let (_, wm_before) = rooms.watch_watermark("room_enroll_a").await.unwrap();

    // A post to Room B that delivers to agent_enroll auto-enrolls the existing Room A member.
    data.write(rooms.post_statement(Post {
        session: "room_enroll_b".into(),
        id: "msg-1".into(),
        at: UnixMillis(30),
        author: RoomAuthor::Human,
        content: serde_json::from_value(json!({"text": "hello"})).unwrap(),
        reply_to: None,
        mentions: vec![],
        deliveries: vec![RoomDelivery::Accepted {
            session_id: "agent_enroll".into(),
            message_id: "op-1".into(),
        }],
        published_evidence: vec![],
    }))
    .await
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), agent_sub.changed())
        .await
        .expect("auto-enrolled member subscription must wake")
        .unwrap();
    let (_, wm_after) = rooms.watch_watermark("room_enroll_a").await.unwrap();
    assert_ne!(
        wm_after, wm_before,
        "auto-enrolling into Room B must wake Room A watchers"
    );
    let shared = rooms
        .state("room_enroll_a")
        .await
        .unwrap()
        .members
        .iter()
        .find(|m| m.session_id == "agent_enroll")
        .unwrap()
        .shared_rooms
        .clone();
    assert!(
        shared.iter().any(|r| r.session_id == "room_enroll_b"),
        "Room A must list Room B as the member's shared room: {shared:?}"
    );

    // A second post to the already-enrolled member must not re-notify it.
    agent_sub.borrow_and_update();
    data.write(rooms.post_statement(Post {
        session: "room_enroll_b".into(),
        id: "msg-2".into(),
        at: UnixMillis(31),
        author: RoomAuthor::Human,
        content: serde_json::from_value(json!({"text": "again"})).unwrap(),
        reply_to: None,
        mentions: vec![],
        deliveries: vec![RoomDelivery::Accepted {
            session_id: "agent_enroll".into(),
            message_id: "op-2".into(),
        }],
        published_evidence: vec![],
    }))
    .await
    .unwrap();
    assert!(
        !agent_sub.has_changed().unwrap(),
        "re-posting to an enrolled member must not notify it again"
    );
}

#[tokio::test]
async fn room_member_backend_label_formats_every_backend_shape() {
    use maka_agent_state::room::RoomStore;

    let dir = tempdir().unwrap();
    let (root, _store, owner) = open_test_root(dir.path()).await;
    let data = root.data_writer().unwrap();
    let rooms = RoomStore::new(data.clone(), owner.clone());
    create_session(&root, "room_backend", "Backend Room", 10, None).await;

    let agent_config = |title: &str, extra: serde_json::Value| {
        let mut cfg = json!({
            "title": title,
            "labels": [],
            "pinned": false
        });
        if let Some(object) = extra.as_object() {
            for (key, value) in object {
                cfg[key.clone()] = value.clone();
            }
        }
        cfg
    };
    let cases: Vec<(&str, serde_json::Value, Option<&str>)> = vec![
        (
            "agent_be_model",
            agent_config(
                "Model Agent",
                json!({"backend": {"kind": "model", "connectionId": "conn-1", "modelId": "gpt-5.2"}}),
            ),
            Some("gpt-5.2"),
        ),
        (
            "agent_be_codex",
            agent_config(
                "Codex Agent",
                json!({"backend": {"kind": "executor", "selection": {"executor": "external", "settings": {"runtime": "codex"}}}}),
            ),
            Some("Codex"),
        ),
        (
            "agent_be_antigravity",
            agent_config(
                "Antigravity Agent",
                json!({"backend": {"kind": "executor", "selection": {"executor": "external", "settings": {"runtime": "antigravity"}}}}),
            ),
            Some("Antigravity"),
        ),
        (
            "agent_be_claude",
            agent_config(
                "Claude Agent",
                json!({"backend": {"kind": "executor", "selection": {"executor": "external", "settings": {"runtime": "claude"}}}}),
            ),
            Some("Claude Code"),
        ),
        (
            "agent_be_acp",
            agent_config(
                "ACP Agent",
                json!({"backend": {"kind": "executor", "selection": {"executor": "external", "settings": {"runtime": "deepseek-harness"}}}}),
            ),
            Some("deepseek-harness"),
        ),
        (
            "agent_be_codebuddy",
            agent_config(
                "Codebuddy Agent",
                json!({"backend": {"kind": "executor", "selection": {"executor": "external", "settings": {"runtime": "codebuddy-code"}}}}),
            ),
            Some("codebuddy-code"),
        ),
        (
            "agent_be_codex_model",
            agent_config(
                "Codex Model Agent",
                json!({"backend": {"kind": "executor", "selection": {"executor": "external", "settings": {"runtime": "codex", "model": "gpt-6.3-astra"}}}}),
            ),
            Some("Codex · gpt-6.3-astra"),
        ),
        (
            "agent_be_switched",
            agent_config(
                "Switched Agent",
                json!({
                    "appliedRole": {"backendLabel": "Stale Label"},
                    "backend": {"kind": "model", "connectionId": "conn-1", "modelId": "new-model"}
                }),
            ),
            Some("new-model"),
        ),
        (
            "agent_be_runtime_default",
            agent_config(
                "Runtime Default Agent",
                json!({
                    "appliedRole": {"backendLabel": "Codex · gpt-old"},
                    "backend": {"kind": "executor", "selection": {"executor": "external", "settings": {"runtime": "codex"}}}
                }),
            ),
            Some("Codex"),
        ),
        (
            "agent_be_fallback",
            agent_config(
                "Fallback Agent",
                json!({"appliedRole": {"backendLabel": "Legacy Label"}}),
            ),
            Some("Legacy Label"),
        ),
    ];
    let mut members = Vec::new();
    for (id, cfg, _) in &cases {
        root.create_session(id, &format!("fp-{id}"), cfg, 100)
            .await
            .unwrap();
        members.push(id.to_string());
    }
    data.write(rooms.create_statement("room_backend".into()))
        .await
        .unwrap();
    data.write(rooms.add_members_statement("room_backend".into(), members, UnixMillis(21)))
        .await
        .unwrap();

    let state = rooms.state("room_backend").await.unwrap();
    for (id, _, expected) in &cases {
        let member = state
            .members
            .iter()
            .find(|m| m.session_id == *id)
            .unwrap_or_else(|| panic!("member {id} missing from room state"));
        assert_eq!(
            member.backend_label.as_deref(),
            *expected,
            "backend label mismatch for {id}"
        );
    }

    // Sessions without an explicit backend fall back to the backend of their
    // latest message Run (remembered_backend).
    async fn admit_run(store: &Store, owner: &RunOwner, session: &str, backend: BackendSpec) {
        let empty = ContentBlob::json(&json!({})).unwrap();
        let input_text = MessageInput::from("hi".to_string());
        let source = RootSourceMessage {
            message: DeliveredMessage {
                message_id: format!("m-{session}"),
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
            content: source.message.content.clone(),
            request_fingerprint: None,
            source_messages: vec![source],
        })
        .unwrap();
        let spec = RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: session.to_owned(),
            owner: owner.clone(),
            turn_id: Uuid::new_v4().to_string(),
            origin: RunOrigin::Local,
            trigger: Trigger::Message {
                message_id: format!("m-{session}"),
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
            system_prompt: empty.reference().clone(),
            tool_selection: empty.reference().clone(),
            input: input.reference().clone(),
            budget: Budget {
                tokens: None,
                retries: 1,
                deadline: None,
            },
            budget_basis: None,
        };
        store
            .admit(Admission::new(spec, UnixMillis(300), vec![empty, input]))
            .await
            .unwrap();
    }
    let empty_ref = ContentBlob::json(&json!({})).unwrap().reference().clone();
    create_session(&root, "agent_remember_model", "Remember Model", 200, None).await;
    create_session(
        &root,
        "agent_remember_executor",
        "Remember Executor",
        201,
        None,
    )
    .await;
    admit_run(
        &_store,
        &owner,
        "agent_remember_model",
        BackendSpec::Model {
            binding: test_binding(),
            descriptor: empty_ref.clone(),
        },
    )
    .await;
    admit_run(
        &_store,
        &owner,
        "agent_remember_executor",
        BackendSpec::Executor {
            selection: maka_agent_facts::executor::Selection {
                host_root_id: None,
                executor: "external".into(),
                settings: maka_agent_facts::executor::Settings {
                    runtime: Some("codex".into()),
                    model: None,
                    thinking_level: None,
                },
            },
            descriptor: empty_ref,
        },
    )
    .await;
    data.write(rooms.add_members_statement(
        "room_backend".into(),
        vec![
            "agent_remember_model".into(),
            "agent_remember_executor".into(),
        ],
        UnixMillis(202),
    ))
    .await
    .unwrap();
    let state = rooms.state("room_backend").await.unwrap();
    assert_eq!(
        state
            .members
            .iter()
            .find(|m| m.session_id == "agent_remember_model")
            .unwrap()
            .backend_label
            .as_deref(),
        Some("fixture"),
        "remembered model backend must label the member"
    );
    assert_eq!(
        state
            .members
            .iter()
            .find(|m| m.session_id == "agent_remember_executor")
            .unwrap()
            .backend_label
            .as_deref(),
        Some("Codex"),
        "remembered executor backend must label the member"
    );
}

#[tokio::test]
async fn catalog_status_blocked_tracks_only_live_runs() {
    use maka_agent_facts::{
        durable::{BlockerId, BlockerKind, ExternalTaskId},
        executor::Selection as ExecutorSelection,
    };
    use maka_plugin_core::operation::OperationCleanup;

    let dir = tempdir().unwrap();
    let (root, store, owner) = open_test_root(dir.path()).await;
    let catalog =
        SessionCatalog::new(root.data_writer().unwrap(), owner.clone(), "s_".into()).unwrap();

    create_session(&root, "s_monitor", "Monitor", 1_000, None).await;
    let empty = ContentBlob::json(&json!({})).unwrap();
    let input = ContentBlob::json(&RunInput::Message {
        content: "tick".to_owned().into(),
        request_fingerprint: None,
        source_messages: vec![],
    })
    .unwrap();

    let admit = |at: i64, external: bool| {
        let mut spec = run_spec(
            "s_monitor",
            &owner,
            input.reference().clone(),
            empty.reference(),
        );
        if external {
            spec.backend = BackendSpec::Executor {
                selection: ExecutorSelection {
                    host_root_id: None,
                    executor: "external".into(),
                    settings: Default::default(),
                },
                descriptor: empty.reference().clone(),
            };
        }
        let blobs = vec![empty.clone(), input.clone()];
        let store = store.clone();
        async move {
            let admitted = store
                .admit(Admission::new(spec, UnixMillis(at), blobs))
                .await
                .unwrap();
            (admitted.facts[0].run, admitted.head)
        }
    };

    let (failed_run, failed_head) = admit(2_000, true).await;
    let failed_claim = store.claim(failed_run).await.unwrap();
    let task = ExternalTaskId::new();
    let failed_head = store
        .append(
            &failed_claim,
            failed_head,
            vec![
                Change::new(
                    Fact::ExternalTaskPrepared {
                        task,
                        descriptor: empty.reference().clone(),
                        live_workspace: false,
                    },
                    UnixMillis(2_050),
                ),
                Change::new(Fact::ExternalTaskAdmitted { task }, UnixMillis(2_060)),
                Change::new(
                    Fact::ExternalTaskCleanupObserved {
                        task,
                        cleanup: OperationCleanup::Confirmed,
                    },
                    UnixMillis(2_070),
                ),
                Change::new(
                    Fact::Blocked {
                        blocker: BlockerId::new(),
                        reason: BlockerKind::ExternalTaskUnobservable {
                            descriptor: empty.reference().clone(),
                        },
                    },
                    UnixMillis(2_100),
                ),
            ],
            vec![empty.clone()],
        )
        .await
        .unwrap()
        .head;

    let live_blocked = catalog.record("s_monitor").await.unwrap().unwrap();
    assert!(live_blocked.status.working);
    assert!(live_blocked.status.blocked);

    store
        .append(
            &failed_claim,
            failed_head,
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Failed,
                    diagnostic: Some("external task lost".into()),
                },
                UnixMillis(2_200),
            )],
            vec![],
        )
        .await
        .unwrap();

    let after_failed = catalog.record("s_monitor").await.unwrap().unwrap();
    assert!(!after_failed.status.working);
    assert!(
        !after_failed.status.blocked,
        "terminated failed run with unresolved blocker must not keep session status.blocked true"
    );
    let latest_failed = after_failed.status.latest.unwrap();
    assert_eq!(latest_failed.run, failed_run);
    assert_eq!(latest_failed.terminal, Some(Terminal::Failed));
    assert!(latest_failed.blocked);

    let (healthy_run, _) = admit(3_000, false).await;
    terminate_run(&store, healthy_run, 3_100).await;

    let after_healthy = catalog.record("s_monitor").await.unwrap().unwrap();
    assert!(!after_healthy.status.working);
    assert!(!after_healthy.status.blocked);
    let latest_healthy = after_healthy.status.latest.unwrap();
    assert_eq!(latest_healthy.run, healthy_run);
    assert_eq!(latest_healthy.terminal, Some(Terminal::Completed));
    assert!(!latest_healthy.blocked);

    let (waiting_run, waiting_head) = admit(4_000, false).await;
    let waiting_claim = store.claim(waiting_run).await.unwrap();
    store
        .append(
            &waiting_claim,
            waiting_head,
            vec![Change::new(
                Fact::Blocked {
                    blocker: BlockerId::new(),
                    reason: BlockerKind::ExternalTaskUnobservable {
                        descriptor: empty.reference().clone(),
                    },
                },
                UnixMillis(4_100),
            )],
            vec![empty.clone()],
        )
        .await
        .unwrap();

    let during_live_block = catalog.record("s_monitor").await.unwrap().unwrap();
    assert!(during_live_block.status.working);
    assert!(
        during_live_block.status.blocked,
        "live blocked run must still mark session status.blocked true"
    );

    terminate_run(&store, waiting_run, 4_200).await;
    let after_resolved = catalog.record("s_monitor").await.unwrap().unwrap();
    assert!(!after_resolved.status.working);
    assert!(!after_resolved.status.blocked);
}

#[tokio::test]
async fn realtime_run_keeps_main_prefix_and_uses_occurrence_for_voice_choices() {
    use maka_agent_facts::{
        durable::{CallSpeaker, CallUtterance, FactId},
        tool_call::ToolSettlement,
    };
    let dir = tempdir().unwrap();
    let (root, store, owner) = open_test_root(dir.path()).await;
    let session = "s_baka";
    create_session(&root, session, "Baka", 1, None).await;
    let catalog =
        SessionCatalog::new(root.data_writer().unwrap(), owner.clone(), "s_".into()).unwrap();
    let first = admit_user_message(&store, &owner, session, "first", 2).await;
    terminate_run(&store, first, 3).await;
    let history = store.session_history(owner.clone(), session.into());
    let prefix = history.capture().await.unwrap();
    let empty = ContentBlob::json(&json!({})).unwrap();
    let input = ContentBlob::json(&RunInput::Realtime {
        provider: "voice".into(),
        model: "live".into(),
    })
    .unwrap();
    let mut spec = run_spec(
        session,
        &owner,
        input.reference().clone(),
        empty.reference(),
    );
    spec.backend = BackendSpec::Realtime {
        provider: "voice".into(),
        model: "live".into(),
    };
    spec.trigger = Trigger::Realtime;
    let before = catalog.record(session).await.unwrap().unwrap();
    let opened = store
        .admit(Admission::new(
            spec.clone(),
            UnixMillis(4),
            vec![empty.clone(), input.clone()],
        ))
        .await
        .unwrap();
    let call = opened.facts[0].run;
    assert_eq!(store.latest_run(session.into()).await.unwrap(), Some(first));
    assert!(!store.latest_run_is_active(session.into()).await.unwrap());
    let only = catalog.record(session).await.unwrap().unwrap();
    assert_eq!(only.status, before.status);
    assert_eq!(only.read_state, before.read_state);
    assert!(!only.status.working);
    let delegate = admit_user_message(&store, &owner, session, "delegate", 5).await;
    assert_eq!(
        store.latest_run(session.into()).await.unwrap(),
        Some(delegate)
    );
    let claim = store.claim(call).await.unwrap();
    let tool = Change::new(
        Fact::CallToolAdmitted {
            name: "GetRuntimeSnapshot".into(),
            input_digest: "abc".into(),
        },
        UnixMillis(8),
    );
    let returned = Change::new(
        Fact::CallToolSettled {
            operation: tool.id,
            settlement: ToolSettlement::Returned,
            output: json!("ok"),
        },
        UnixMillis(9),
    );
    let line = |speaker, sequence| {
        Change::new(
            Fact::CallUtterance(CallUtterance {
                call_id: call,
                sequence,
                occurred_at: UnixMillis(7),
                speaker,
                text: "确认".into(),
                interrupted: false,
                outbox_ref: None,
            }),
            UnixMillis(10),
        )
    };
    let user = line(CallSpeaker::User, 4);
    let assistant = line(CallSpeaker::Baka, 5);
    let (yes, no) = (user.id, assistant.id);
    store
        .append(
            &claim,
            opened.head,
            vec![tool, returned, user, assistant],
            vec![],
        )
        .await
        .unwrap();
    store.rebuild(call).await.unwrap();
    let lines = store
        .recent_utterances(owner.clone(), session.into(), 0, 10)
        .await
        .unwrap();
    assert_eq!(
        lines
            .iter()
            .map(|(_, v)| (v.sequence, v.occurred_at.0))
            .collect::<Vec<_>>(),
        [(4, 7), (5, 7)]
    );
    assert_eq!(
        history
            .capture_at(prefix.through_sequence)
            .await
            .unwrap()
            .digest,
        prefix.digest
    );
    store
        .check_voice_choice(owner.clone(), session.into(), yes, 6)
        .await
        .unwrap();
    for (id, shown) in [(yes, 7), (yes, 8), (no, 6), (FactId::new(), 6)] {
        assert!(
            store
                .check_voice_choice(owner.clone(), session.into(), id, shown)
                .await
                .is_err()
        );
    }
    let both = catalog.record(session).await.unwrap().unwrap();
    assert!(both.status.working);
    assert_eq!(both.status.latest.unwrap().run, delegate);
    let head = maka_agent_state::Head::from(&store.frontier(call).await.unwrap());
    store
        .append(
            &claim,
            head,
            (6..=132).map(|seq| line(CallSpeaker::User, seq)).collect(),
            vec![],
        )
        .await
        .unwrap();
    let calls = store
        .call_summaries(owner.clone(), session.into())
        .await
        .unwrap();
    assert_eq!(calls[0].count, 129);
    let page = store
        .call_page(owner.clone(), session.into(), call, 0, 100)
        .await
        .unwrap();
    assert_eq!(page.len(), 100);
    let rest = store
        .call_page(
            owner.clone(),
            session.into(),
            call,
            page.last().unwrap().sequence,
            100,
        )
        .await
        .unwrap();
    assert_eq!(rest.len(), 29);
    let mut seq = 0;
    let mut delivered = Vec::new();
    while let Some((next, text)) = store
        .call_delta(owner.clone(), session.into(), seq)
        .await
        .unwrap()
    {
        assert!(next > seq && text.len() <= 32768);
        seq = next;
        delivered.extend(serde_json::from_str::<Vec<serde_json::Value>>(&text).unwrap());
    }
    assert_eq!(delivered.len(), 130);
    assert_eq!(delivered[0]["tool"], "GetRuntimeSnapshot");
    assert!(delivered[0]["result"]["fact"].is_string());
    assert!(delivered[0].get("output").is_none());
    for (i, item) in delivered[1..].iter().enumerate() {
        assert_eq!(item["sequence"], i + 4);
    }
    terminate_run(&store, delegate, 11).await;
    let main_done = catalog.record(session).await.unwrap().unwrap();
    assert!(!main_done.status.working);
    terminate_run(&store, call, 12).await;
    let all_done = catalog.record(session).await.unwrap().unwrap();
    assert_eq!(main_done.status, all_done.status);
    assert_eq!(main_done.read_state, all_done.read_state);
    let (second, _) = store
        .admit_call(spec, UnixMillis(13), vec![empty, input])
        .await
        .unwrap();
    let main = admit_user_message(&store, &owner, session, "next", 14).await;
    let running = catalog.record(session).await.unwrap().unwrap();
    terminate_run(&store, second.run(), 15).await;
    let after = catalog.record(session).await.unwrap().unwrap();
    assert!(after.status.working);
    assert_eq!(running.status, after.status);
    assert_eq!(running.read_state, after.read_state);
    terminate_run(&store, main, 16).await;
    let data = root.data_writer().unwrap();
    let freeze = async || {
        let policy = maka_agent_facts::configuration::policy::StorageLifecyclePolicy {
            cold_archive_after_days: Some(14),
            archive_explicitly_archived: true,
            prune_stale_traces_after_days: None,
        };
        let sweep = maka_agent_state::cold_archive::apply_storage_lifecycle(
            &data,
            policy,
            20 * 86_400_000,
            false,
            None,
        )
        .await
        .unwrap();
        assert_eq!(sweep.frozen_sessions, 1);
    };
    freeze().await;
    let thawed = store
        .call_summaries(owner.clone(), session.into())
        .await
        .unwrap();
    assert_eq!(thawed.len(), 1);
    assert_eq!(thawed[0].count, 129);
    assert_eq!(thawed[0].ended_at, Some(UnixMillis(12)));
    freeze().await;
    assert_eq!(
        store
            .call_page(owner.clone(), session.into(), call, 0, 100)
            .await
            .unwrap(),
        page
    );
    assert_eq!(
        store
            .call_summaries(owner.clone(), session.into())
            .await
            .unwrap(),
        thawed
    );
    assert!(
        store
            .check_voice_choice(owner, session.into(), yes, 6)
            .await
            .is_err()
    );
}
