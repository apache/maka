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
        BackendSpec, Budget, ExecutionIdentity, Fact, FactId, RunOrigin, RunOwner, RunSpec,
        SCHEMA_VERSION, StopRequester, Terminal, Trigger, UnixMillis,
    },
    execution::{CollaborationMode, ModelBinding},
    input::{DeliveredMessage, MessageInput, RunInput},
    language::Language,
    message::{
        MessageDisposition, MessageOrigin, Placement as SubmittedPlacement, RootSourceMessage,
    },
};
use maka_agent_state::{
    Admission, Change, ContentBlob, DriverDomain, Store,
    queue::{Consume, Placement, PreparedRequest, QueueCommand, QueueEdit, RequestId},
    session_catalog::{Filter, Position, SessionCatalog, SideQuestions},
};
use maka_event_log::{
    RootStore,
    root::{RootNamespaces, RootOwner},
    sessions::{CatalogFilter, CatalogScope},
};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

async fn open_store(base: &std::path::Path) -> (RootStore, Store) {
    let ns = RootNamespaces {
        ownership: base.join("owners"),
        control: base.join("control"),
    };
    let path = base.join("root");
    let owner = if path.exists() {
        RootOwner::open_existing(&path, &ns)
    } else {
        RootOwner::create(&path, &ns)
    }
    .unwrap();
    let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    let root = RootStore::open(Arc::new(owner), &catalog).await.unwrap();
    let data = root.data_writer().unwrap();
    let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
    (root, store)
}

fn material(owner: &RunOwner, session: &str, trigger: Trigger) -> (RunSpec, ContentBlob) {
    let input = ContentBlob::json(&RunInput::Message {
        content: "fixture".to_owned().into(),
        request_fingerprint: None,
        source_messages: vec![],
    })
    .unwrap();
    let reference = input.reference().clone();
    let spec = RunSpec {
        schema_version: SCHEMA_VERSION,
        session_id: session.into(),
        owner: owner.clone(),
        turn_id: Uuid::new_v4().to_string(),
        origin: RunOrigin::Local,
        trigger,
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
                connection_id: "fixture".into(),
                connection_slug: "fixture".into(),
                model: "fixture".into(),
            },
            descriptor: reference.clone(),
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
        system_prompt: reference.clone(),
        tool_selection: reference.clone(),
        input: reference,
        budget: Budget {
            tokens: None,
            retries: 0,
            deadline: None,
        },
        budget_basis: None,
    };
    (spec, input)
}

async fn enqueue(
    store: &Store,
    mut spec: RunSpec,
    input: ContentBlob,
    message_id: &str,
    (origin, placement): (Option<MessageOrigin>, Placement),
) {
    let origin = match spec.trigger {
        Trigger::Goal { goal_id } => {
            spec.budget_basis = Some(input.reference().clone());
            Some(MessageOrigin::Goal {
                goal_id: goal_id.to_string(),
                objective: "fixture".into(),
            })
        }
        _ => origin,
    };
    let content: MessageInput = "fixture".to_owned().into();
    let source = ContentBlob::json(&RootSourceMessage {
        message: DeliveredMessage {
            message_id: message_id.into(),
            origin,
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
    let queue = store.queue();
    let session = spec.session_id.clone();
    let revision = queue.revision(session.clone()).await.unwrap();
    queue
        .execute(
            session,
            QueueCommand {
                id: FactId::new(),
                at: UnixMillis(1000),
                expected_revision: revision,
                edit: QueueEdit::Enqueue {
                    placement,
                    request: Box::new(PreparedRequest {
                        id: RequestId(message_id.into()),
                        message_id: message_id.into(),
                        enqueue_memory_epoch: None,
                        source: source.reference().clone(),
                        resources: input.reference().clone(),
                        spec,
                        required_tools: Default::default(),
                    }),
                },
            },
            vec![input, source],
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn work_facts_admission_survives_lost_receipt_and_crash() {
    use maka_event_log::{
        CommitTopic, StoreError,
        writeback::{Prepared, Statement},
    };
    use maka_plugin_core::{
        scope::Scope,
        storage::{Data, Mutation, Namespace},
    };

    struct CursorWrite<S>(S);
    impl<S: Statement> Statement for CursorWrite<S> {
        type Value = ();
        type Output = ();
        fn execute(&self, c: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
            let result = self.0.execute(c)?;
            Ok(Prepared {
                value: (),
                changed: result.changed,
                notification: result.notification.with_topic(CommitTopic::BakaWatches),
            })
        }
        fn committed(_: ()) {}
        fn isolated_rejection(error: &StoreError) -> bool {
            S::isolated_rejection(error)
        }
    }

    const CHILD: &str = "MAKA_WORK_FACTS_ADMISSION_CHILD";
    const SESSION: &str = "s_baka";
    const TEXT: &str = "<work_facts_delta>\n[]\n</work_facts_delta>";
    let ns = Namespace::new("maka.test.work", Scope::Profile).unwrap();
    if let Some(path) = std::env::var_os(CHILD) {
        let (root, store) = open_store(std::path::Path::new(&path)).await;
        root.create_session(SESSION, SESSION, &json!({"title":SESSION}), 1000)
            .await
            .unwrap();
        let owner = serde_json::from_value(
            json!({"deployment":Uuid::new_v4(),"namespace":[Uuid::new_v4()]}),
        )
        .unwrap();
        let (spec, input) = material(
            &owner,
            SESSION,
            Trigger::Message {
                message_id: "m_user".into(),
            },
        );
        enqueue(
            &store,
            spec.clone(),
            input,
            "m_user",
            (None, Placement::Followup),
        )
        .await;
        let queued = store.queue().read(SESSION.into()).await.unwrap();
        let content = MessageInput::from(TEXT.to_owned());
        let delta = ContentBlob::json(&DeliveredMessage {
            message_id: "m_delta".into(),
            origin: Some(MessageOrigin::WorkFactsDelta {}),
            submitted_content_digest: content.content_digest().unwrap(),
            content,
        })
        .unwrap();
        let cursor = |key: &str, expected_revision| Mutation {
            key: key.into(),
            expected_revision,
            data: Data::Present(json!(42)),
        };
        let admit = |spec, contents, revision| {
            let write = root
                .prepare_plugin_data_statement(
                    &ns,
                    vec![cursor("a", None), cursor("b", revision)],
                    &root.data_writer().unwrap(),
                )
                .unwrap();
            Admission::new(spec, UnixMillis(1001), contents)
                .with_queue(Consume {
                    session: SESSION.into(),
                    requests: vec![RequestId("m_user".into())],
                    expected_revision: queued.revision,
                })
                .with_work_facts_delta(delta.clone(), CursorWrite(write))
        };
        let mut notices = root.subscribe_topic(CommitTopic::BakaWatches);
        let replacement = ContentBlob::json(&RunInput::Message {
            content: "replacement".to_owned().into(),
            request_fingerprint: None,
            source_messages: vec![],
        })
        .unwrap();
        let mut altered = spec.clone();
        altered.input = replacement.reference().clone();
        let error = store
            .admit(admit(altered, vec![replacement], None))
            .await
            .unwrap_err();
        assert!(
            matches!(error.underlying(), StoreError::InvalidTransition(reason)
            if reason == "Run admission does not match frozen followup request"),
            "{error}"
        );

        let stale = admit(spec.clone(), vec![], None);
        root.plugin_data_batch(&ns, vec![cursor("b", None)])
            .await
            .unwrap();
        let error = store.admit(stale.clone()).await.unwrap_err();
        assert!(
            matches!(error.underlying(), StoreError::RevisionConflict { .. }),
            "{error}"
        );
        assert!(!store.admission_recorded(&stale).await.unwrap());
        assert_eq!(store.queue().read(SESSION.into()).await.unwrap(), queued);
        assert!(root.plugin_data(&ns, "a").await.unwrap().is_none());
        assert!(!notices.has_changed().unwrap());

        let admission = admit(spec, vec![], Some(1));
        let writer = store.clone();
        let attempt = admission.clone();
        drop(tokio::spawn(
            async move { writer.admit(attempt).await.unwrap() },
        ));
        tokio::time::timeout(std::time::Duration::from_secs(10), notices.changed())
            .await
            .unwrap()
            .unwrap();
        assert!(store.admission_recorded(&admission).await.unwrap());
        let replay = store.admit(admission.clone()).await.unwrap();
        assert_eq!(replay.facts[0].id, admission.fact_id());
        assert!(!notices.has_changed().unwrap());
        std::process::exit(86);
    }

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().to_owned();
    let status = tokio::task::spawn_blocking(move || {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "session_activity::work_facts_admission_survives_lost_receipt_and_crash",
            ])
            .env(CHILD, path)
            .status()
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(status.code(), Some(86));
    let (root, store) = open_store(temp.path()).await;
    let run = store.latest_run(SESSION.into()).await.unwrap().unwrap();
    let view = store.frontier(run).await.unwrap();
    assert!(view.steps.is_empty());
    let reference = view.spec.work_facts_delta.unwrap();
    let delta: DeliveredMessage =
        serde_json::from_slice(&store.content(run, reference).await.unwrap()).unwrap();
    assert_eq!(delta.message_id, "m_delta");
    assert_eq!(delta.origin, Some(MessageOrigin::WorkFactsDelta {}));
    assert_eq!(delta.content.text, TEXT);
    assert!(
        store
            .queue()
            .read(SESSION.into())
            .await
            .unwrap()
            .entries
            .is_empty()
    );
    assert_eq!(
        root.plugin_data(&ns, "a").await.unwrap().unwrap().revision,
        1
    );
    assert_eq!(
        root.plugin_data(&ns, "b").await.unwrap().unwrap().revision,
        2
    );
    root.close().await.unwrap();
}

#[tokio::test]
async fn joined_agent_stays_hidden_only_for_wakes_from_its_own_root_and_room() {
    use maka_agent_facts::room::RoomAuthor;
    use maka_agent_state::room::guest::{BeginJoin, Change as GuestChange, Home, Update};

    let temp = tempfile::tempdir().unwrap();
    let (root, store) = open_store(temp.path()).await;
    let data = root.data_writer().unwrap();
    let owner: RunOwner =
        serde_json::from_value(json!({"deployment":Uuid::new_v4(),"namespace":[Uuid::new_v4()]}))
            .unwrap();
    let catalog = SessionCatalog::new(data.clone(), owner.clone(), "s_".into()).unwrap();
    for (id, home_room, other_root, other_room) in [
        ("s_one", "team", "other", "team"),
        ("s_two", "project", "home", "other"),
    ] {
        root.create_session(id, id, &json!({"title":id}), 1000)
            .await
            .unwrap();
        let join = data
            .write(BeginJoin {
                home: Home {
                    peer_id: "peer".into(),
                    root_id: "home".into(),
                },
                invite_id: id.into(),
                room_id: home_room.into(),
                room_title: "Team".into(),
                home_name: "Home".into(),
                mode: "collaborate".into(),
                routes_json: "{}".into(),
                local_session_id: Some(id.into()),
                human_display_name: "Alice".into(),
                at: 1001,
            })
            .await
            .unwrap();
        data.write(Update {
            membership_id: format!("seat_{id}"),
            change: GuestChange::Activate {
                new_agent: true,
                join_id: join.join_id,
                routes_json: None,
            },
            at: 1002,
        })
        .await
        .unwrap();
        let wake = async |root: &str, room: &str| {
            let message_id = Uuid::new_v4().to_string();
            let (spec, input) = material(
                &owner,
                id,
                Trigger::Message {
                    message_id: message_id.clone(),
                },
            );
            let origin = MessageOrigin::Room {
                root_id: Some(root.into()),
                session_id: room.into(),
                message_id: message_id.clone(),
                author: RoomAuthor::RemoteHuman {
                    root_id: root.into(),
                },
                reply_to: None,
                mentions: vec![],
                hop_count: Some(1),
            };
            enqueue(
                &store,
                spec,
                input,
                &message_id,
                (Some(origin), Placement::Followup),
            )
            .await;
            catalog.record(id).await.unwrap().unwrap()
        };
        let own = wake("home", home_room).await;
        assert_eq!(
            own.home_room.unwrap().session_id,
            format!("maka://root/home/session/{home_room}")
        );
        let reused = wake(other_root, other_room).await;
        assert!(
            reused.metadata.configuration.get("homeRoom").is_none(),
            "{id}"
        );
        assert!(reused.metadata.revision > own.metadata.revision);
    }
}

#[tokio::test]
async fn goal_admission_waits_for_all_descendants_but_not_other_conversations() {
    let temp = tempfile::tempdir().unwrap();
    let (root, store) = open_store(temp.path()).await;
    let owner: RunOwner =
        serde_json::from_value(json!({"deployment":Uuid::new_v4(),"namespace":[Uuid::new_v4()]}))
            .unwrap();
    let catalog =
        SessionCatalog::new(root.data_writer().unwrap(), owner.clone(), "s_".into()).unwrap();
    for (id, parent) in [
        ("s_root", None),
        ("s_child", Some("s_root")),
        ("s_grandchild", Some("s_child")),
        ("s_other", None),
    ] {
        root.create_session(id, id, &json!({"title":id,"parentSessionId":parent}), 1000)
            .await
            .unwrap();
    }

    let start = |session: &str| {
        let (spec, input) = material(
            &owner,
            session,
            Trigger::Message {
                message_id: Uuid::new_v4().to_string(),
            },
        );
        Admission::new(spec, UnixMillis(1000), vec![input])
    };
    let settle = |run, head| {
        let store = &store;
        async move {
            let claim = store.claim(run).await.unwrap();
            store
                .append(
                    &claim,
                    head,
                    vec![Change::new(
                        Fact::RunTerminated {
                            terminal: Terminal::Completed,
                            diagnostic: None,
                        },
                        UnixMillis(1001),
                    )],
                    vec![],
                )
                .await
                .unwrap();
        }
    };
    let queue = store.queue();
    let head = || queue.admittable_followup(owner.clone(), "s_root".into(), "s_".into());
    let (goal_spec, input) = material(
        &owner,
        "s_root",
        Trigger::Goal {
            goal_id: Uuid::new_v4(),
        },
    );
    enqueue(
        &store,
        goal_spec.clone(),
        input.clone(),
        "goal-message",
        (None, Placement::Followup),
    )
    .await;
    assert_eq!(
        head().await.unwrap().unwrap().1.request.message_id,
        "goal-message"
    );
    store.admit(start("s_other")).await.unwrap();
    let child = start("s_child");
    let child_run = child.run();
    let child_head = store.admit(child).await.unwrap().head;
    let caller = ExecutionIdentity {
        session_id: "s_child".into(),
        turn_id: store.frontier(child_run).await.unwrap().spec.turn_id,
        run_id: child_run,
    };
    let (spec, worker_input) = material(
        &owner,
        "s_grandchild",
        Trigger::Message {
            message_id: "worker-message".into(),
        },
    );
    enqueue(
        &store,
        spec.clone(),
        worker_input,
        "worker-message",
        (
            Some(MessageOrigin::Session {
                execution: caller.clone(),
                hop_count: None,
            }),
            Placement::Followup,
        ),
    )
    .await;
    let deep = Admission::new(spec, UnixMillis(1000), vec![]).with_queue(Consume {
        session: "s_grandchild".into(),
        requests: vec![RequestId("worker-message".into())],
        expected_revision: queue.revision("s_grandchild".into()).await.unwrap(),
    });
    let deep_run = deep.run();
    let deep_head = store.admit(deep).await.unwrap().head;
    let goal = Admission::new(goal_spec, UnixMillis(1000), vec![input])
        .with_goal_completion_owner("s_".into());
    assert!(head().await.unwrap().is_none());
    settle(child_run, child_head).await;

    let badge = || async {
        let page = catalog
            .page(
                CatalogScope::Profile,
                None,
                Position::Start,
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
                },
                32,
            )
            .await
            .unwrap();
        page.sessions
            .iter()
            .find(|record| record.metadata.id == "s_root")
            .unwrap()
            .has_active_children
    };
    assert!(
        badge().await,
        "work below an idle child still lights up the root"
    );
    let error = store.admit(goal.clone()).await.unwrap_err();
    assert!(
        matches!(error.underlying(), maka_event_log::StoreError::SessionBusy),
        "{error}"
    );
    assert!(store.latest_run("s_root".into()).await.unwrap().is_none());
    let (user, input) = material(
        &owner,
        "s_root",
        Trigger::Message {
            message_id: "user-message".into(),
        },
    );
    enqueue(
        &store,
        user,
        input,
        "user-message",
        (None, Placement::Followup),
    )
    .await;
    let consume = async |session: &str, message: &str| {
        let (revision, entry) = queue
            .admittable_followup(owner.clone(), session.into(), "s_".into())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(entry.request.message_id, message);
        let admission =
            Admission::new(entry.request.spec, UnixMillis(1000), vec![]).with_queue(Consume {
                session: session.into(),
                requests: vec![entry.request.id],
                expected_revision: revision,
            });
        let run = admission.run();
        let admitted = store.admit(admission).await.unwrap();
        settle(run, admitted.head).await;
        run
    };
    consume("s_root", "user-message").await;

    root.register_message_completion("s_", "s_grandchild", "worker-message", "s_child", json!({}))
        .await
        .unwrap();
    settle(deep_run, deep_head).await;
    assert!(!badge().await);
    assert!(
        head().await.unwrap().is_none(),
        "the finished child still owes its result to the parent"
    );
    let error = store.admit(goal.clone()).await.unwrap_err();
    assert!(
        matches!(error.underlying(), maka_event_log::StoreError::SessionBusy),
        "{error}"
    );
    let watch = root
        .message_completions_for_recipient("s_", "s_grandchild", "s_child", None)
        .await
        .unwrap()
        .entries
        .pop()
        .unwrap();
    let (mut completion, input) = material(
        &owner,
        "s_child",
        Trigger::Message {
            message_id: "completion".into(),
        },
    );
    completion.permission_basis = store
        .frontier(child_run)
        .await
        .unwrap()
        .spec
        .permission_basis;
    enqueue(
        &store,
        completion,
        input,
        "completion",
        (
            Some(MessageOrigin::SessionCompletion {
                session_id: "s_grandchild".into(),
                message_id: "worker-message".into(),
            }),
            Placement::Completion { caller: child_run },
        ),
    )
    .await;
    root.settle_message_completion("s_", &watch.key, None)
        .await
        .unwrap();
    assert!(
        head().await.unwrap().is_none(),
        "the queued result can still wake the intermediate caller"
    );
    consume("s_child", "completion").await;

    let active = start("s_grandchild");
    let worker = active.run();
    store.admit(active).await.unwrap();
    let (held, input) = material(
        &owner,
        "s_grandchild",
        Trigger::Message {
            message_id: "held-message".into(),
        },
    );
    enqueue(
        &store,
        held,
        input,
        "held-message",
        (
            Some(MessageOrigin::Session {
                execution: caller,
                hop_count: None,
            }),
            Placement::Followup,
        ),
    )
    .await;
    root.register_message_completion("s_", "s_grandchild", "held-message", "s_child", json!({}))
        .await
        .unwrap();
    root.data_writer()
        .unwrap()
        .write(store.stop_run_statement(
            worker,
            FactId::new(),
            UnixMillis(1002),
            StopRequester::User,
        ))
        .await
        .unwrap();
    let claim = store.claim(worker).await.unwrap();
    let stopped = store.frontier(worker).await.unwrap();
    store
        .append(
            &claim,
            (&stopped).into(),
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Cancelled,
                    diagnostic: None,
                },
                UnixMillis(1003),
            )],
            vec![],
        )
        .await
        .unwrap();
    drop(claim);
    assert_eq!(
        queue.read("s_grandchild".into()).await.unwrap().entries[0].placement,
        Placement::Held
    );
    let guard = store
        .quiescence_guard(owner.clone(), "s_grandchild".into())
        .unwrap();
    assert!(!guard.observe().await.unwrap().is_quiescent());
    let c = rusqlite::Connection::open(temp.path().join("root/runtime-rust.sqlite")).unwrap();
    maka_event_log::content::register_sql_functions(&c).unwrap();
    assert!(guard.validate(&c).is_err());
    guard
        .validate_settled(&c)
        .expect("a stopped conversation can be archived with its held message");
    drop(c);
    assert!(
        root.has_message_completions("s_", "s_grandchild", "s_child")
            .await
            .unwrap()
    );
    assert!(
        head().await.unwrap().unwrap().1.request.message_id == "goal-message",
        "neither a held message's watch nor an unrelated Run may wedge the Goal"
    );
    let run = goal.run();
    store.admit(goal).await.unwrap();
    assert_eq!(store.latest_run("s_root".into()).await.unwrap(), Some(run));
    root.close().await.unwrap();
}

#[tokio::test]
async fn latest_runs_and_pending_all_return_exact_batch_results_and_respect_owner_and_terminal_bounds()
 {
    use maka_agent_facts::interaction::{
        InteractionOutcome, InteractionQuestion, InteractionRecord, InteractionRequest,
        QuestionOption,
    };
    use maka_agent_state::LatestRun;
    use std::collections::BTreeMap;

    let temp = tempfile::tempdir().unwrap();
    let (root, store) = open_store(temp.path()).await;
    let owner_a: RunOwner = serde_json::from_value(
        json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
    )
    .unwrap();
    let owner_b: RunOwner = serde_json::from_value(
        json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
    )
    .unwrap();

    for session in [
        "s_no_run",
        "s_active",
        "s_completed",
        "s_failed",
        "s_other_owner",
    ] {
        root.create_session(session, session, &json!({ "title": session }), 1000)
            .await
            .unwrap();
    }

    assert!(store.latest_runs(Vec::new()).await.unwrap().is_empty());
    assert!(
        store
            .interactions()
            .pending_all(owner_a.clone())
            .await
            .unwrap()
            .is_empty()
    );

    let admit = |owner: &RunOwner, session: &str, at: i64| {
        let store = &store;
        let owner = owner.clone();
        let session = session.to_owned();
        async move {
            let (spec, input) = material(
                &owner,
                &session,
                Trigger::Message {
                    message_id: format!("msg_{at}"),
                },
            );
            let admission = Admission::new(spec, UnixMillis(at), vec![input]);
            let run = admission.run();
            store.admit(admission).await.unwrap();
            run
        }
    };
    let terminate = |run, terminal: Terminal, at: i64| {
        let store = &store;
        async move {
            let claim = store.claim(run).await.unwrap();
            let view = store.frontier(run).await.unwrap();
            store
                .append(
                    &claim,
                    (&view).into(),
                    vec![Change::new(
                        Fact::RunTerminated {
                            terminal,
                            diagnostic: None,
                        },
                        UnixMillis(at),
                    )],
                    vec![],
                )
                .await
                .unwrap();
        }
    };

    let active_run = admit(&owner_a, "s_active", 100).await;
    let old_completed = admit(&owner_a, "s_completed", 101).await;
    terminate(old_completed, Terminal::Failed, 102).await;
    let latest_completed = admit(&owner_a, "s_completed", 103).await;
    terminate(latest_completed, Terminal::Completed, 104).await;
    let failed_run = admit(&owner_a, "s_failed", 105).await;
    terminate(failed_run, Terminal::Failed, 106).await;
    let other_owner_run = admit(&owner_b, "s_other_owner", 107).await;

    let latest = store
        .latest_runs(vec![
            "s_no_run".into(),
            "s_active".into(),
            "s_completed".into(),
            "s_failed".into(),
        ])
        .await
        .unwrap();
    assert_eq!(
        latest,
        BTreeMap::from([
            (
                "s_active".into(),
                LatestRun {
                    run: active_run,
                    terminal: None,
                },
            ),
            (
                "s_completed".into(),
                LatestRun {
                    run: latest_completed,
                    terminal: Some(Terminal::Completed),
                },
            ),
            (
                "s_failed".into(),
                LatestRun {
                    run: failed_run,
                    terminal: Some(Terminal::Failed),
                },
            ),
        ])
    );

    let establish_question = |run, session: &str, request_id: &str, created_at: u64| {
        let store = &store;
        let session = session.to_owned();
        let request_id = request_id.to_owned();
        async move {
            let claim = store.claim(run).await.unwrap();
            let view = store.frontier(run).await.unwrap();
            let record = InteractionRecord {
                request_id: request_id.clone(),
                execution: ExecutionIdentity {
                    session_id: session,
                    turn_id: view.spec.turn_id.clone(),
                    run_id: run,
                },
                created_at,
                request: InteractionRequest::Question {
                    tool_use_id: format!("tool_{request_id}"),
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
                .establish(&claim, (&view).into(), record, None, vec![])
                .await
                .unwrap();
        }
    };

    // Pending interaction on owner_a live run, an answered one on owner_a, one on a run that
    // later becomes terminal, and one on owner_b (must be isolated by owner).
    let active_run_2 = admit(&owner_a, "s_no_run", 108).await;
    establish_question(active_run, "s_active", "req_live_a", 200).await;
    establish_question(active_run, "s_active", "req_answered", 201).await;
    store
        .interactions()
        .commit_outcome(
            "s_active",
            "req_answered",
            InteractionOutcome::QuestionAnswer {
                answers: vec![Some("Yes".into())],
                committed_at: 202,
            },
        )
        .await
        .unwrap();
    establish_question(active_run_2, "s_no_run", "req_terminal", 199).await;
    establish_question(other_owner_run, "s_other_owner", "req_other_owner", 150).await;

    let before_terminal = store
        .interactions()
        .pending_all(owner_a.clone())
        .await
        .unwrap();
    assert_eq!(
        before_terminal
            .iter()
            .map(|r| (r.execution.session_id.as_str(), r.request_id.as_str()))
            .collect::<Vec<_>>(),
        vec![("s_no_run", "req_terminal"), ("s_active", "req_live_a")]
    );

    terminate(active_run_2, Terminal::Cancelled, 210).await;
    let after_terminal = store
        .interactions()
        .pending_all(owner_a.clone())
        .await
        .unwrap();
    assert_eq!(
        after_terminal
            .iter()
            .map(|r| (r.execution.session_id.as_str(), r.request_id.as_str()))
            .collect::<Vec<_>>(),
        vec![("s_active", "req_live_a")]
    );

    let owner_b_pending = store
        .interactions()
        .pending_all(owner_b.clone())
        .await
        .unwrap();
    assert_eq!(
        owner_b_pending
            .iter()
            .map(|r| (r.execution.session_id.as_str(), r.request_id.as_str()))
            .collect::<Vec<_>>(),
        vec![("s_other_owner", "req_other_owner")]
    );

    root.close().await.unwrap();
}

#[tokio::test]
async fn queued_followup_admission_allows_rebound_tool_selection_but_rejects_authority_changes() {
    let temp = tempfile::tempdir().unwrap();
    let (root, store) = open_store(&temp.path().join("state")).await;
    root.create_session("s_rebind", "s_rebind", &json!({"title": "s_rebind"}), 100)
        .await
        .unwrap();
    let owner = serde_json::from_value(
        json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
    )
    .unwrap();
    let (mut spec, input) = material(
        &owner,
        "s_rebind",
        Trigger::Message {
            message_id: "m_rebind".into(),
        },
    );
    spec.allowed_tools = Some(vec!["UpgradeTool".into()]);
    enqueue(
        &store,
        spec.clone(),
        input,
        "m_rebind",
        (None, Placement::Followup),
    )
    .await;
    let queued = store.queue().read("s_rebind".into()).await.unwrap();
    let rebound_tools = ContentBlob::json(&json!({"version": 2})).unwrap();

    let mut escalated = spec.clone();
    escalated.allowed_tools = Some(vec!["UpgradeTool".into(), "BrandNewTool".into()]);
    escalated.tool_selection = rebound_tools.reference().clone();
    let error = store
        .admit(
            Admission::new(escalated, UnixMillis(101), vec![rebound_tools.clone()]).with_queue(
                Consume {
                    session: "s_rebind".into(),
                    requests: vec![RequestId("m_rebind".into())],
                    expected_revision: queued.revision,
                },
            ),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error.underlying(), maka_event_log::StoreError::InvalidTransition(reason)
        if reason == "Run admission does not match frozen followup request"),
        "{error}"
    );

    let mut rebound = spec;
    rebound.tool_selection = rebound_tools.reference().clone();
    let commit = store
        .admit(
            Admission::new(rebound, UnixMillis(102), vec![rebound_tools.clone()]).with_queue(
                Consume {
                    session: "s_rebind".into(),
                    requests: vec![RequestId("m_rebind".into())],
                    expected_revision: queued.revision,
                },
            ),
        )
        .await
        .unwrap();
    let bytes = store
        .content(commit.facts[0].run, rebound_tools.reference().clone())
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
        json!({"version": 2})
    );
    root.close().await.unwrap();
}
#[tokio::test]
async fn consumed_worker_reports_follows_steering_interrupt_handoff_and_ignores_manual_stop() {
    use maka_agent_facts::message::finished_run_identity;
    use maka_agent_state::queue::{Followup, PreparedEnqueue, WorkerReportStatus};

    let temp = tempfile::tempdir().unwrap();
    let (root, store) = open_store(&temp.path().join("state")).await;
    for session in ["s_baka", "s_worker_handoff", "s_worker_manual"] {
        root.create_session(session, session, &json!({"title": session}), 100)
            .await
            .unwrap();
    }
    let owner = serde_json::from_value(
        json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
    )
    .unwrap();
    let terminate = |run, terminal, at| {
        let store = store.clone();
        async move {
            let claim = store.claim(run).await.unwrap();
            let view = store.frontier(run).await.unwrap();
            store
                .append(
                    &claim,
                    (&view).into(),
                    vec![Change::new(
                        Fact::RunTerminated {
                            terminal,
                            diagnostic: None,
                        },
                        UnixMillis(at),
                    )],
                    vec![],
                )
                .await
                .unwrap();
        }
    };

    let (wh_spec, wh_input) = material(
        &owner,
        "s_worker_handoff",
        Trigger::Message {
            message_id: "w1".into(),
        },
    );
    let worker_handoff_run = store
        .admit(Admission::new(wh_spec, UnixMillis(101), vec![wh_input]))
        .await
        .unwrap()
        .facts[0]
        .run;
    terminate(worker_handoff_run, Terminal::Completed, 102).await;

    let report_id = finished_run_identity("s_worker_handoff", worker_handoff_run);
    let (spec1, input1) = material(
        &owner,
        "s_baka",
        Trigger::Message {
            message_id: report_id.clone(),
        },
    );
    enqueue(
        &store,
        spec1.clone(),
        input1.clone(),
        &report_id,
        (None, Placement::Followup),
    )
    .await;
    let rev1 = store.queue().revision("s_baka".into()).await.unwrap();
    let run1 = store
        .admit(
            Admission::new(spec1, UnixMillis(110), vec![input1]).with_queue(Consume {
                session: "s_baka".into(),
                requests: vec![RequestId(report_id)],
                expected_revision: rev1,
            }),
        )
        .await
        .unwrap()
        .facts[0]
        .run;

    let writer = root.data_writer().unwrap();
    let interrupt_and_admit = |interrupted_run, req_id: &str, at: i64| {
        let writer = writer.clone();
        let store = store.clone();
        let owner = owner.clone();
        let req_id = req_id.to_owned();
        async move {
            let (spec, input) = material(
                &owner,
                "s_baka",
                Trigger::Message {
                    message_id: format!("m_{req_id}"),
                },
            );
            let msg: MessageInput = "steering interrupt".to_owned().into();
            let source = ContentBlob::json(&RootSourceMessage {
                message: DeliveredMessage {
                    message_id: format!("m_{req_id}"),
                    origin: None,
                    submitted_content_digest: msg.content_digest().unwrap(),
                    content: msg.clone(),
                },
                unprepared_content: msg,
                submitted_placement: SubmittedPlacement::NextTurn,
                disposition: MessageDisposition::Followup,
                submitted_intent: None,
                from_channel: false,
            })
            .unwrap();
            let rev = store.queue().revision("s_baka".into()).await.unwrap();
            writer
                .write(PreparedEnqueue {
                    session: "s_baka".into(),
                    command: QueueCommand {
                        id: FactId::new(),
                        at: UnixMillis(at),
                        expected_revision: rev,
                        edit: QueueEdit::Enqueue {
                            request: Box::new(PreparedRequest {
                                id: RequestId(req_id.clone()),
                                message_id: format!("m_{req_id}"),
                                enqueue_memory_epoch: None,
                                source: source.reference().clone(),
                                resources: input.reference().clone(),
                                spec: spec.clone(),
                                required_tools: Default::default(),
                            }),
                            placement: Placement::Followup,
                        },
                    },
                    contents: vec![input.clone(), source],
                    followup: Some(Followup::Interrupt {
                        run: interrupted_run,
                        stop: FactId::new(),
                    }),
                })
                .await
                .unwrap();
            terminate(interrupted_run, Terminal::Cancelled, at + 1).await;
            let rev_after = store.queue().revision("s_baka".into()).await.unwrap();
            store
                .admit(
                    Admission::new(spec, UnixMillis(at + 2), vec![input]).with_queue(Consume {
                        session: "s_baka".into(),
                        requests: vec![RequestId(req_id)],
                        expected_revision: rev_after,
                    }),
                )
                .await
                .unwrap()
                .facts[0]
                .run
        }
    };

    let run2 = interrupt_and_admit(run1, "handoff_1", 120).await;
    let run3 = interrupt_and_admit(run2, "handoff_2", 130).await;
    assert_eq!(
        store
            .queue()
            .worker_reports(
                "s_baka".into(),
                vec![("s_worker_handoff".into(), worker_handoff_run)],
                Default::default(),
            )
            .await
            .unwrap()
            .get(&worker_handoff_run),
        Some(&WorkerReportStatus::Waiting),
        "report stays unconsumed while the interrupted handoff chain is still running"
    );
    terminate(run3, Terminal::Completed, 140).await;
    assert_eq!(
        store
            .queue()
            .worker_reports(
                "s_baka".into(),
                vec![("s_worker_handoff".into(), worker_handoff_run)],
                Default::default(),
            )
            .await
            .unwrap()
            .get(&worker_handoff_run),
        Some(&WorkerReportStatus::Consumed),
        "completed successor across steering_interrupt handoff must consume the worker report"
    );

    // Control: a manual user Stop followed by a fresh message (interrupted_run IS NULL) must not
    // consume the report handled by the manually cancelled run.
    let (wm_spec, wm_input) = material(
        &owner,
        "s_worker_manual",
        Trigger::Message {
            message_id: "w2".into(),
        },
    );
    let worker_manual_run = store
        .admit(Admission::new(wm_spec, UnixMillis(150), vec![wm_input]))
        .await
        .unwrap()
        .facts[0]
        .run;
    terminate(worker_manual_run, Terminal::Completed, 151).await;
    let manual_report_id = finished_run_identity("s_worker_manual", worker_manual_run);
    let (spec_m, input_m) = material(
        &owner,
        "s_baka",
        Trigger::Message {
            message_id: manual_report_id.clone(),
        },
    );
    enqueue(
        &store,
        spec_m.clone(),
        input_m.clone(),
        &manual_report_id,
        (None, Placement::Followup),
    )
    .await;
    let rev_m = store.queue().revision("s_baka".into()).await.unwrap();
    let run_manual = store
        .admit(
            Admission::new(spec_m, UnixMillis(160), vec![input_m]).with_queue(Consume {
                session: "s_baka".into(),
                requests: vec![RequestId(manual_report_id)],
                expected_revision: rev_m,
            }),
        )
        .await
        .unwrap()
        .facts[0]
        .run;
    root.data_writer()
        .unwrap()
        .write(store.stop_run_statement(
            run_manual,
            FactId::new(),
            UnixMillis(161),
            StopRequester::User,
        ))
        .await
        .unwrap();
    terminate(run_manual, Terminal::Cancelled, 162).await;

    let (spec_new, input_new) = material(
        &owner,
        "s_baka",
        Trigger::Message {
            message_id: "unrelated_topic".into(),
        },
    );
    enqueue(
        &store,
        spec_new.clone(),
        input_new.clone(),
        "unrelated_topic",
        (None, Placement::Followup),
    )
    .await;
    let rev_new = store.queue().revision("s_baka".into()).await.unwrap();
    let run_new = store
        .admit(
            Admission::new(spec_new, UnixMillis(170), vec![input_new]).with_queue(Consume {
                session: "s_baka".into(),
                requests: vec![RequestId("unrelated_topic".into())],
                expected_revision: rev_new,
            }),
        )
        .await
        .unwrap()
        .facts[0]
        .run;
    terminate(run_new, Terminal::Completed, 171).await;
    assert_eq!(
        store
            .queue()
            .worker_reports(
                "s_baka".into(),
                vec![("s_worker_manual".into(), worker_manual_run)],
                Default::default(),
            )
            .await
            .unwrap()
            .get(&worker_manual_run),
        Some(&WorkerReportStatus::Waiting),
        "a fresh message after manual Stop has no interrupted_run edge and must not settle the report"
    );

    root.close().await.unwrap();
}

#[tokio::test]
async fn steering_interrupt_preserves_pending_completion_for_followup_admission() {
    use maka_agent_state::queue::{Followup, MessageResolution, PreparedEnqueue};

    let temp = tempfile::tempdir().unwrap();
    let (root, store) = open_store(&temp.path().join("state")).await;
    for session in ["s_parent", "s_parent_session_stop", "s_worker"] {
        root.create_session(session, session, &json!({"title": session}), 100)
            .await
            .unwrap();
    }
    let owner = serde_json::from_value(
        json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
    )
    .unwrap();

    let (caller_spec, caller_input) = material(
        &owner,
        "s_parent",
        Trigger::Message {
            message_id: "m_caller".into(),
        },
    );
    let caller_run = store
        .admit(Admission::new(
            caller_spec,
            UnixMillis(101),
            vec![caller_input],
        ))
        .await
        .unwrap()
        .facts[0]
        .run;
    let caller_view = store.frontier(caller_run).await.unwrap();

    let (mut comp_spec, comp_input) = material(
        &owner,
        "s_parent",
        Trigger::Message {
            message_id: "comp_1".into(),
        },
    );
    comp_spec.permission_basis = caller_view.spec.permission_basis;
    enqueue(
        &store,
        comp_spec.clone(),
        comp_input.clone(),
        "comp_1",
        (
            Some(MessageOrigin::SessionCompletion {
                session_id: "s_worker".into(),
                message_id: "m_worker_1".into(),
            }),
            Placement::Completion { caller: caller_run },
        ),
    )
    .await;

    let (steer_spec, steer_input) = material(
        &owner,
        "s_parent",
        Trigger::Message {
            message_id: "m_steer".into(),
        },
    );
    let steer_msg: MessageInput = "interrupt caller".to_owned().into();
    let steer_source = ContentBlob::json(&RootSourceMessage {
        message: DeliveredMessage {
            message_id: "m_steer".into(),
            origin: None,
            submitted_content_digest: steer_msg.content_digest().unwrap(),
            content: steer_msg.clone(),
        },
        unprepared_content: steer_msg,
        submitted_placement: SubmittedPlacement::NextTurn,
        disposition: MessageDisposition::Followup,
        submitted_intent: None,
        from_channel: false,
    })
    .unwrap();
    let rev = store.queue().revision("s_parent".into()).await.unwrap();
    root.data_writer()
        .unwrap()
        .write(PreparedEnqueue {
            session: "s_parent".into(),
            command: QueueCommand {
                id: FactId::new(),
                at: UnixMillis(110),
                expected_revision: rev,
                edit: QueueEdit::Enqueue {
                    request: Box::new(PreparedRequest {
                        id: RequestId("steer_1".into()),
                        message_id: "m_steer".into(),
                        enqueue_memory_epoch: None,
                        source: steer_source.reference().clone(),
                        resources: steer_input.reference().clone(),
                        spec: steer_spec.clone(),
                        required_tools: Default::default(),
                    }),
                    placement: Placement::Followup,
                },
            },
            contents: vec![steer_input.clone(), steer_source],
            followup: Some(Followup::Interrupt {
                run: caller_run,
                stop: FactId::new(),
            }),
        })
        .await
        .unwrap();

    assert_eq!(
        store
            .queue()
            .resolve_message("s_parent".into(), "comp_1".into())
            .await
            .unwrap(),
        MessageResolution::Pending,
        "steering_interrupt must not cancel queued SessionCompletion entries"
    );
    assert!(
        store
            .queue()
            .preserves_completions_after_stop(caller_run)
            .await
            .unwrap()
    );
    assert!(
        !store.queue().is_holding("s_parent".into()).await.unwrap(),
        "steering_interrupt must not enter user-Stop hold"
    );

    let claim = store.claim(caller_run).await.unwrap();
    let stopped_caller = store.frontier(caller_run).await.unwrap();
    store
        .append(
            &claim,
            (&stopped_caller).into(),
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Cancelled,
                    diagnostic: None,
                },
                UnixMillis(111),
            )],
            vec![],
        )
        .await
        .unwrap();
    drop(claim);

    let rev_after = store.queue().revision("s_parent".into()).await.unwrap();
    let comp_run = store
        .admit(
            Admission::new(comp_spec, UnixMillis(120), vec![comp_input]).with_queue(Consume {
                session: "s_parent".into(),
                requests: vec![RequestId("comp_1".into())],
                expected_revision: rev_after,
            }),
        )
        .await
        .unwrap()
        .facts[0]
        .run;
    assert_eq!(
        store
            .queue()
            .resolve_message("s_parent".into(), "comp_1".into())
            .await
            .unwrap(),
        MessageResolution::Delivered {
            run: comp_run,
            shared: false,
        }
    );

    // Control: a non-user, non-steering Stop still retracts pending completions.
    let (other_spec, other_input) = material(
        &owner,
        "s_parent_session_stop",
        Trigger::Message {
            message_id: "m_other_caller".into(),
        },
    );
    let other_run = store
        .admit(Admission::new(
            other_spec,
            UnixMillis(130),
            vec![other_input],
        ))
        .await
        .unwrap()
        .facts[0]
        .run;
    let other_view = store.frontier(other_run).await.unwrap();
    let (mut other_comp, other_comp_input) = material(
        &owner,
        "s_parent_session_stop",
        Trigger::Message {
            message_id: "comp_2".into(),
        },
    );
    other_comp.permission_basis = other_view.spec.permission_basis;
    enqueue(
        &store,
        other_comp,
        other_comp_input,
        "comp_2",
        (
            Some(MessageOrigin::SessionCompletion {
                session_id: "s_worker".into(),
                message_id: "m_worker_2".into(),
            }),
            Placement::Completion { caller: other_run },
        ),
    )
    .await;
    root.data_writer()
        .unwrap()
        .write(store.stop_run_statement(
            other_run,
            FactId::new(),
            UnixMillis(131),
            StopRequester::Session {
                session_id: "s_peer".into(),
            },
        ))
        .await
        .unwrap();
    assert_eq!(
        store
            .queue()
            .resolve_message("s_parent_session_stop".into(), "comp_2".into())
            .await
            .unwrap(),
        MessageResolution::Cancelled
    );
    assert!(
        !store
            .queue()
            .preserves_completions_after_stop(other_run)
            .await
            .unwrap()
    );

    root.close().await.unwrap();
}

#[tokio::test]
async fn remote_answer_pages_drain_the_binding_index_without_prioritizing_latest() {
    use maka_agent_state::cross_root::{PendingAnswers, WorkRoute, WorkTarget};
    use maka_event_log::{
        StoreError,
        writeback::{Notification, Prepared, Statement},
    };

    struct Register(WorkTarget);
    impl Statement for Register {
        type Value = ();
        type Output = ();
        fn execute(&self, db: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
            let target = &self.0;
            WorkRoute {
                root: target.root.clone(),
                manager: target.manager.clone(),
                binding_id: target.binding_id,
                adopted: false,
                version: 0,
                queue_revision: 0,
                snapshot_digest: String::new(),
                finished: None,
            }
            .bind(db, &target.owner, &target.session, Uuid::new_v4())?;
            for i in 1..=7 {
                target.watch_answer(db, Uuid::from_u128(i), &format!("m_{i}"))?;
            }
            Ok(Prepared {
                value: (),
                changed: true,
                notification: Notification::NONE,
            })
        }
        fn committed(_: ()) {}
        fn isolated_rejection(error: &StoreError) -> bool {
            WorkTarget::is_rejection(error)
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let (root, store) = open_store(temp.path()).await;
    let session = "s_remote";
    root.create_session(session, session, &json!({"title":session}), 100)
        .await
        .unwrap();
    let owner: RunOwner =
        serde_json::from_value(json!({"deployment":Uuid::new_v4(),"namespace":[Uuid::new_v4()]}))
            .unwrap();
    let binding_id = Uuid::new_v4();
    let writer = root.data_writer().unwrap();
    writer
        .write(Register(WorkTarget {
            owner: owner.clone(),
            session: session.into(),
            root: "a".repeat(64),
            manager: "s_baka".into(),
            binding_id,
        }))
        .await
        .unwrap();
    for i in 1..=7 {
        let message_id = format!("m_{i}");
        let (spec, input) = material(
            &owner,
            session,
            Trigger::Message {
                message_id: message_id.clone(),
            },
        );
        enqueue(
            &store,
            spec.clone(),
            input.clone(),
            &message_id,
            (None, Placement::Followup),
        )
        .await;
        if i == 7 {
            break;
        }
        let revision = store.queue().revision(session.into()).await.unwrap();
        let admission =
            Admission::new(spec, UnixMillis(1000 + i * 2), vec![input]).with_queue(Consume {
                session: session.into(),
                requests: vec![RequestId(message_id)],
                expected_revision: revision,
            });
        let run = admission.run();
        store.admit(admission).await.unwrap();
        let claim = store.claim(run).await.unwrap();
        let view = store.frontier(run).await.unwrap();
        store
            .append(
                &claim,
                (&view).into(),
                vec![Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis(1001 + i * 2),
                )],
                vec![],
            )
            .await
            .unwrap();
    }
    let page = async |limit| {
        writer
            .query(PendingAnswers {
                owner: owner.clone(),
                session: session.into(),
                binding_id,
                limit,
            })
            .await
            .unwrap()
            .into_iter()
            .map(|(d, _)| d.message)
            .collect::<Vec<_>>()
    };
    assert_eq!(page(4).await, ["m_1", "m_2", "m_3", "m_4"]);
    assert_eq!(page(10).await.len(), 6);
    root.close().await.unwrap();
}

#[tokio::test]
async fn human_handover_interaction_drives_waiting_and_needs_you_catalog_and_clears_on_complete_or_timeout()
 {
    use maka_agent_facts::interaction::{
        ClosureReason, HumanHandoverPromptKind, InteractionOutcome, InteractionRecord,
        InteractionRequest,
    };

    let temp = tempfile::tempdir().unwrap();
    let (root, store) = open_store(temp.path()).await;
    let owner: RunOwner = serde_json::from_value(
        json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
    )
    .unwrap();
    root.create_session(
        "s_handover",
        "s_handover",
        &json!({"title": "Handover"}),
        100,
    )
    .await
    .unwrap();
    let (spec, input) = material(
        &owner,
        "s_handover",
        Trigger::Message {
            message_id: "m_handover".into(),
        },
    );
    let admission = Admission::new(spec, UnixMillis(100), vec![input]);
    let run = admission.run();
    store.admit(admission).await.unwrap();
    let execution = ExecutionIdentity {
        session_id: "s_handover".into(),
        turn_id: "t_handover".into(),
        run_id: run,
    };
    let claim = store.claim(run).await.unwrap();
    let establish = |req_id: &str, at: u64| {
        let store = store.clone();
        let execution = execution.clone();
        let claim = claim.clone();
        let req_id = req_id.to_owned();
        async move {
            let head = store.frontier(run).await.unwrap();
            let record = InteractionRecord {
                execution,
                request_id: req_id,
                created_at: at,
                request: InteractionRequest::HumanHandover {
                    tool_use_id: "tu_pty".into(),
                    process_ref: "maka://runtime/background-tasks/pty_1".into(),
                    reason: "Enter sudo password".into(),
                    prompt_kind: HumanHandoverPromptKind::SecretPrompt,
                },
                outcome: None,
            };
            store
                .interactions()
                .establish(&claim, (&head).into(), record, None, vec![])
                .await
                .unwrap();
        }
    };

    use maka_agent_state::session_catalog::ActivityFilter;
    let catalog =
        SessionCatalog::new(root.data_writer().unwrap(), owner.clone(), "s_".into()).unwrap();
    let needs_you_filter = || Filter {
        base: CatalogFilter {
            roots_only: true,
            archived_only: false,
            include_archived: false,
        },
        activity: ActivityFilter::NeedsYou,
        room: None,
        side: SideQuestions::Hidden,
        exclude_incognito: false,
        grouped_only: false,
        exclude_scheduled: false,
    };

    // 1. Open HumanHandover -> session appears in NeedsYou with Status::Waiting.
    establish("req_handover_complete", 110).await;
    let needs_you = catalog
        .page(
            CatalogScope::Profile,
            None,
            Position::Start,
            needs_you_filter(),
            10,
        )
        .await
        .unwrap();
    assert_eq!(needs_you.pending_session_count, 1);
    assert_eq!(needs_you.sessions.len(), 1);
    assert_eq!(needs_you.sessions[0].metadata.id, "s_handover");
    assert_eq!(
        needs_you.sessions[0].status.pending_interaction_since,
        Some(110)
    );

    // 2. Completing HumanHandover removes it from NeedsYou.
    store
        .interactions()
        .commit_outcome(
            "s_handover",
            "req_handover_complete",
            InteractionOutcome::HumanHandoverCompleted { committed_at: 120 },
        )
        .await
        .unwrap();
    let after_complete = catalog
        .page(
            CatalogScope::Profile,
            None,
            Position::Start,
            needs_you_filter(),
            10,
        )
        .await
        .unwrap();
    assert_eq!(after_complete.pending_session_count, 0);
    assert!(after_complete.sessions.is_empty());

    // 3. Soft-timeout ClosureReason::TimedOut also cleanly exits NeedsYou.
    establish("req_handover_timeout", 130).await;
    let needs_you_again = catalog
        .page(
            CatalogScope::Profile,
            None,
            Position::Start,
            needs_you_filter(),
            10,
        )
        .await
        .unwrap();
    assert_eq!(needs_you_again.sessions.len(), 1);
    store
        .interactions()
        .commit_outcome(
            "s_handover",
            "req_handover_timeout",
            InteractionOutcome::Closure {
                reason: ClosureReason::TimedOut,
                committed_at: 140,
            },
        )
        .await
        .unwrap();
    let after_timeout = catalog
        .page(
            CatalogScope::Profile,
            None,
            Position::Start,
            needs_you_filter(),
            10,
        )
        .await
        .unwrap();
    assert_eq!(after_timeout.pending_session_count, 0);
    assert!(after_timeout.sessions.is_empty());
    root.close().await.unwrap();
}
