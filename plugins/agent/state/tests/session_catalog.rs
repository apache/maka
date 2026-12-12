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
        needs_you_only: false,
        room: None,
        side: SideQuestions::Hidden,
        exclude_incognito: false,
        grouped_only: false,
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
    assert_ne!(
        rev_after_text, rev_after_non_catalog,
        "catalog message insert must bump catalog revision"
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
async fn catalog_revision_ignores_activity_only_run_updates() {
    let dir = tempfile::tempdir().unwrap();
    let (root, _store, owner) = open_test_root(dir.path()).await;
    for index in 0..4 {
        create_session(&root, &format!("agent:test:s{index}"), None).await;
    }
    let catalog = SessionCatalog::new(root.clone(), owner.clone(), "agent:test:".into());
    let first = catalog
        .page(CatalogScope::All, None, Position::Start, root_filter(), 2)
        .await
        .unwrap();
    let cursor = first.next_cursor.clone().expect("expected second page");

    let db = root.database();
    db.write(|c| {
        c.execute(
            "INSERT INTO agent_catalog_runs (
                owner, session, run, admission_sequence, live, terminal, stopped,
                blocked, unknown_effects, cleanup_pending, terminal_sequence, late_sequence
            ) VALUES (?1, 'agent:test:s0', 'run-1', 1, 1, 0, 0, 0, 0, 0, 0, 0)",
            [&owner.key],
        )?;
        Ok(())
    })
    .await
    .unwrap();

    // After a structural insert, get a fresh page 1 and then perform activity-only updates.
    let page1 = catalog
        .page(CatalogScope::All, None, Position::Start, root_filter(), 2)
        .await
        .unwrap();
    let page1_cursor = page1.next_cursor.clone().expect("expected second page");

    // Repeated activity-only updates must not invalidate the structural cursor.
    for seq in 1..=3 {
        db.write(move |c| {
            c.execute(
                "UPDATE agent_catalog_runs
                 SET live = ?1, terminal = ?2, stopped = ?2, blocked = ?1,
                     unknown_effects = ?1, cleanup_pending = ?1,
                     terminal_sequence = ?3, late_sequence = ?4
                 WHERE run = 'run-1'",
                rusqlite::params![seq % 2, (seq + 1) % 2, seq * 5, seq * 6],
            )?;
            Ok(())
        })
        .await
        .unwrap();

        let page2 = catalog
            .page(
                CatalogScope::All,
                Some(page1.revision.clone()),
                Position::After(page1_cursor.clone()),
                root_filter(),
                2,
            )
            .await
            .expect("activity-only run updates must not invalidate catalog continuation");
        assert_eq!(page2.sessions.len(), 2);
    }

    // No-op structural update (same values) must not invalidate the structural cursor.
    db.write(|c| {
        c.execute(
            "UPDATE agent_catalog_runs
             SET owner = owner, session = session, admission_sequence = admission_sequence
             WHERE run = 'run-1'",
            [],
        )?;
        Ok(())
    })
    .await
    .unwrap();

    let page2_noop = catalog
        .page(
            CatalogScope::All,
            Some(page1.revision.clone()),
            Position::After(page1_cursor.clone()),
            root_filter(),
            2,
        )
        .await
        .expect("unchanged structural columns must not invalidate catalog continuation");
    assert_eq!(page2_noop.sessions.len(), 2);

    // Structural ordering column update (admission_sequence) must still invalidate.
    db.write(|c| {
        c.execute(
            "UPDATE agent_catalog_runs SET admission_sequence = 2 WHERE run = 'run-1'",
            [],
        )?;
        Ok(())
    })
    .await
    .unwrap();

    let err = catalog
        .page(
            CatalogScope::All,
            Some(page1.revision),
            Position::After(cursor),
            root_filter(),
            2,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::RevisionConflict { .. }));
}
