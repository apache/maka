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

use super::*;
use crate::owner::settings_test_support::{Boundary, Script, mock_ai};

fn input(text: &str) -> WorkUserProgress {
    let mut user = WorkUserProgress::default();
    user.append(text, 1);
    user
}

#[test]
fn remote_cursor_size_only_grows_by_the_turn_digits() {
    let mut cursor = Cursor::default();
    let text = "新".repeat(200);
    let summary = "答".repeat(200);
    let mut first_size = 0;
    for turn in 1..=10_000 {
        cursor.pending.get_or_insert_default().record(
            Some(&input(&text)),
            Some(&Terminal::Completed),
            Some(&summary),
        );
        if turn == 1 {
            first_size = serde_json::to_vec(&cursor).unwrap().len();
        }
    }
    let bytes = serde_json::to_vec(&cursor).unwrap();
    assert_eq!(bytes.len(), first_size + 4);
    let restored: Cursor = serde_json::from_slice(&bytes).unwrap();
    let mut pending = restored.pending.unwrap();
    pending.record(Some(&input("final")), None, None);
    let mut delta = json!({});
    pending.project(&mut delta);
    assert_eq!(
        delta,
        json!({
            "turns":10001, "user":format!("{}\nfinal", "新".repeat(154)),
            "result":"completed", "summary":"答".repeat(160)
        })
    );
}

async fn pending_remote_work(
    fx: &Boundary,
    manager: &str,
    mode: WorkMode,
    adopted: bool,
) -> WorkMemberRef {
    let member = WorkMemberRef {
        root_id: "a".repeat(64),
        session_id: format!("{}{}", fx.owner.prefix, Uuid::new_v4().simple()),
    };
    let run = RunId::new();
    let watch = Watch {
        remote: Some(RemoteWork {
            binding_id: Uuid::new_v4(),
            manager_session_id: manager.into(),
            version: 4,
            snapshot: WorkSnapshot {
                member: WorkMember {
                    root_id: member.root_id.clone(),
                    session_id: member.session_id.clone(),
                    title: "Review".into(),
                    adopted,
                    archived: false,
                    working: false,
                    waiting: false,
                    failed: false,
                    preview: None,
                    updated_at: now(),
                },
                output_sequence: 2,
                run: Some(run),
                terminal: Some(Terminal::Completed),
                summary: Some("fixed".into()),
                interaction: None,
            },
        }),
        mode,
        adopted,
        ..Default::default()
    };
    let mut pending = PendingRemote::default();
    let mut batch = input("plan");
    batch.append("build", 1);
    pending.record(Some(&batch), None, None);
    pending.record(None, Some(&Terminal::Failed), Some("stale"));
    pending.record(Some(&input("repair")), None, None);
    pending.record(None, Some(&Terminal::Completed), Some("fixed"));
    let cursor = Cursor {
        pending: Some(pending),
        ..Default::default()
    };
    let writer = fx.owner.store.data_writer().unwrap();
    let mut write = fx.owner.work_write().unwrap();
    fx.owner
        .stage_watch(&mut write, &member, None, watch, cursor)
        .await
        .unwrap();
    writer.write(write).await.unwrap();
    member
}

#[tokio::test]
async fn settling_remote_worker_marks_done_and_enqueues_mark_read_without_archiving() {
    use maka_agent_state::cross_root::NextOutgoingPerRoot;

    let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { None }).await;
    let fx = Boundary::open(mock, true).await;
    fx.owner.stop_baka_wake().await;
    let opened = fx.mutate("openBaka", json!({})).await;
    let manager = opened["sessionId"].as_str().unwrap();
    let member = pending_remote_work(&fx, manager, WorkMode::Delegated, false).await;
    let worker = member.qualified_id();
    let (rev, mut watch) = fx.owner.work_watch(&member).await.unwrap();
    let run = watch.remote.as_ref().unwrap().snapshot.run.unwrap();
    watch.notified = Some(run);
    watch.report = Report::Pending;
    fx.owner
        .settle_worker(manager, &worker, rev, watch, Some((worker.clone(), run)))
        .await
        .unwrap();
    let writer = fx.owner.store.data_writer().unwrap();
    let due = writer
        .query(NextOutgoingPerRoot {
            owner: fx.owner.run_owner(),
            now: i64::MAX,
            exclude_roots: vec![],
            limit: 4,
        })
        .await
        .unwrap()
        .ready;
    assert_eq!(due.len(), 1);
    assert_eq!(
        due[0].request["operation"]["action"]["binding"]["kind"],
        "mark_read"
    );
    assert_eq!(
        due[0].request["operation"]["action"]["binding"]["run"],
        json!(run)
    );
    let item = fx
        .owner
        .baka_work_items()
        .await
        .unwrap()
        .items
        .pop()
        .unwrap();
    assert_eq!(item.bucket, WorkBucket::Done);
    assert!(!item.members[0].archived);
    fx.shutdown().await;
}

#[tokio::test]
async fn work_write_isolates_revision_conflict_in_concurrent_batch_and_does_not_swallow_rollback_failed()
 {
    let revision_err = RootError::RevisionConflict {
        expected: "1".into(),
        actual: "2".into(),
    };
    assert!(WorkWrite::isolated_rejection(&revision_err));
    assert!(is_watch_revision_conflict(&revision_err));
    assert!(is_watch_revision_conflict(&RootError::StatementRejected {
        cause: Arc::new(RootError::RevisionConflict {
            expected: "1".into(),
            actual: "2".into(),
        }),
        diagnostic: String::new(),
    }));
    let rollback_err = RootError::RollbackFailed {
        cause: Arc::new(RootError::RevisionConflict {
            expected: "1".into(),
            actual: "2".into(),
        }),
        cleanup: rusqlite::Error::InvalidQuery,
    };
    assert!(!is_watch_revision_conflict(&rollback_err));

    let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { None }).await;
    let fx = Boundary::open(mock, true).await;
    fx.owner.stop_baka_wake().await;
    let opened = fx.mutate("openBaka", json!({})).await;
    let manager = opened["sessionId"].as_str().unwrap();
    let member = pending_remote_work(&fx, manager, WorkMode::Delegated, false).await;
    let worker = member.qualified_id();
    let (rev, mut watch) = fx.owner.work_watch(&member).await.unwrap();
    let run = watch.remote.as_ref().unwrap().snapshot.run.unwrap();
    watch.notified = Some(run);
    watch.report = Report::Pending;
    // Advance watch revision so the stale WorkWrite will hit RevisionConflict.
    fx.owner
        .baka
        .storage
        .batch(vec![
            Baka::mutation(watch_key(&worker), rev, &watch).unwrap(),
        ])
        .await
        .unwrap();

    let mut stale = fx.owner.work_write().unwrap();
    let mut settled = watch;
    settled.report = Report::Idle;
    stale.put(watch_key(&worker), rev, &settled).unwrap();

    let writer = fx.owner.store.data_writer().unwrap();
    let sibling_key = "concurrent_sibling_marker".to_owned();
    let sibling = fx
        .owner
        .baka
        .storage
        .prepare_statement(
            vec![Baka::mutation(sibling_key.clone(), None, &json!({"ok": true})).unwrap()],
            &writer,
        )
        .unwrap();

    // Submit the stale WorkWrite and an unrelated sibling write concurrently on the same writer.
    let (stale_res, sibling_res) = tokio::join!(writer.write(stale), writer.write(sibling));
    assert!(
        is_watch_revision_conflict(&stale_res.unwrap_err()),
        "stale WorkWrite must fail with RevisionConflict"
    );
    sibling_res.expect("sibling write in the same batch must commit cleanly");
    let (_, stored) = fx.owner.baka.read::<Value>(&sibling_key).await.unwrap();
    assert_eq!(stored, Some(json!({"ok": true})));
    fx.shutdown().await;
}

#[tokio::test]
async fn upgraded_standalone_archived_done_work_item_survives_wake_pass() {
    let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { None }).await;
    let fx = Boundary::open(mock, true).await;
    fx.owner.stop_baka_wake().await;
    let opened = fx.mutate("openBaka", json!({})).await;
    let manager = opened["sessionId"].as_str().unwrap();
    let worker = fx.create_session_with_tools("Historical Done", &[]).await;
    let root_id = fx.owner.data_source.state_domain.clone();
    let item_id = format!("maka://root/{root_id}/session/{worker}");

    // Archive the worker and seed the post-v121 materialized standalone WorkItemRecord + Watch.
    fx.owner
        .store
        .set_session_archived::<Value>(&worker, true, now())
        .await
        .unwrap();
    let mut write = fx.owner.work_write().unwrap();
    let record = WorkItemRecord {
        id: item_id.clone(),
        mode: WorkMode::Delegated,
        members: BTreeSet::from([WorkMemberRef {
            root_id: root_id.clone(),
            session_id: worker.clone(),
        }]),
        updated_at: now(),
        ..Default::default()
    };
    let watch = Watch {
        mode: WorkMode::Delegated,
        adopted: false,
        work_item_id: Some(item_id.clone()),
        notified: Some(RunId::new()),
        report: Report::Idle,
        remote: None,
        created_at: 0,
        ..Default::default()
    };
    write
        .put(format!("{ITEMS}{item_id}"), None, &record)
        .unwrap();
    write.put(watch_key(&worker), None, &watch).unwrap();
    write.writer.clone().write(write).await.unwrap();

    // Running wake pass must keep the historical standalone Done work item on the board.
    fx.owner.run_baka_wake_pass().await.unwrap();
    let board = fx.owner.baka_work_items().await.unwrap();
    assert_eq!(board.session_id.as_deref(), Some(manager));
    let item = board
        .items
        .iter()
        .find(|i| i.id == item_id)
        .expect("historical standalone Done item must survive wake pass");
    assert_eq!(item.bucket, WorkBucket::Done);
    assert_eq!(item.members.len(), 1);
    assert_eq!(item.members[0].session_id, worker);
    assert!(item.members[0].archived);
    fx.shutdown().await;
}

#[tokio::test]
async fn remote_direct_handoff_preserves_pending_result_and_only_wakes_for_the_next_run() {
    use crate::owner::settings_test_support::tool_call;

    let script = Arc::new(Script::default());
    let mock = mock_ai(script.clone(), |script, req, n| async move {
        script
            .outputs
            .lock()
            .await
            .push(req.messages.last().unwrap().text.clone());
        tool_call(format!("sleep-{n}"), SLEEP, json!({}))
    })
    .await;
    let fx = Boundary::open(mock, true).await;
    fx.owner.stop_baka_wake().await;
    let opened = fx
        .mutate(
            "openBaka",
            json!({"workspace":{"kind":"directory","path":fx.ws_path}}),
        )
        .await;
    let manager = opened["sessionId"].as_str().unwrap();
    let ask = async |message: &str| {
        let sent = fx
            .send(manager, json!({"message":message,"backend":fx.backend()}))
            .await;
        fx.wait_done(manager, &sent).await;
        fx.wait_idle(manager).await;
    };
    ask("start").await;

    let queue = fx.owner.durable.queue();
    let before = queue.revision(manager.into()).await.unwrap();
    let member = pending_remote_work(&fx, manager, WorkMode::Direct, true).await;
    let id = member.qualified_id();
    fx.mutate(
        "changeBakaWorkItem",
        json!({"kind":"set_mode","id":id,"mode":"delegated"}),
    )
    .await;
    fx.owner.run_baka_wake_pass().await.unwrap().unwrap();
    assert_eq!(
        queue.revision(manager.into()).await.unwrap(),
        before,
        "handoff woke Baka for completed Direct work"
    );

    ask("status").await;
    assert_eq!(script.count("fixed").await, 1, "{:?}", script.all().await);

    let key = watch_key(&id);
    let (rev, watch) = fx.owner.baka.read::<Watch>(&key).await.unwrap();
    let mut watch = watch.unwrap();
    let snapshot = &mut watch.remote.as_mut().unwrap().snapshot;
    snapshot.run = Some(RunId::new());
    snapshot.output_sequence += 1;
    snapshot.summary = Some("next build passed".into());
    fx.owner
        .baka
        .storage
        .batch(vec![Baka::mutation(key, rev, &watch).unwrap()])
        .await
        .unwrap();
    fx.owner.run_baka_wake_pass().await.unwrap().unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        script.wait_for("next build passed"),
    )
    .await
    .expect("the next Delegated result must wake Baka");
    fx.wait_idle(manager).await;
    assert_eq!(
        script.count("next build passed").await,
        1,
        "{:?}",
        script.all().await
    );
    fx.shutdown().await;
}

#[tokio::test]
async fn remote_facts_deliver_once_including_on_detach() {
    let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { None }).await;
    let fx = Boundary::open(mock, true).await;
    let opened = fx.mutate("openBaka", json!({})).await;
    let manager = opened["sessionId"].as_str().unwrap();
    let member = pending_remote_work(&fx, manager, WorkMode::Direct, true).await;
    let writer = fx.owner.store.data_writer().unwrap();
    let deliver = async || {
        let (text, write) = fx.owner.work_facts_delta(manager).await.unwrap().unwrap();
        writer.write(write).await.unwrap();
        assert!(fx.owner.work_facts_delta(manager).await.unwrap().is_none());
        let data = text
            .strip_prefix("<work_facts_delta>\n")
            .unwrap()
            .strip_suffix("\n</work_facts_delta>")
            .unwrap();
        serde_json::from_str::<Value>(data).unwrap()
    };
    assert_eq!(
        deliver().await,
        json!([{
            "rootId":member.root_id,"sessionId":member.session_id,"mode":"direct","adopted":true,
            "turns":3,"user":"plan\nbuild\nrepair","result":"completed","summary":"fixed"
        }])
    );

    let key = format!("{CURSORS}{}", member.qualified_id());
    let (rev, cursor) = fx.owner.baka.read::<Cursor>(&key).await.unwrap();
    let mut cursor = cursor.unwrap();
    let pending = cursor.pending.get_or_insert_default();
    pending.record(
        Some(&input("retry")),
        Some(&Terminal::Failed),
        Some("stale"),
    );
    pending.record(None, Some(&Terminal::Cancelled), None);
    pending.record(Some(&input("stop")), None, None);
    let mut write = fx.owner.work_write().unwrap();
    write.put(key, rev, &cursor).unwrap();
    writer.write(write).await.unwrap();
    fx.mutate(
        "changeBakaWorkItem",
        json!({"kind":"detach","rootId":member.root_id,"sessionId":member.session_id}),
    )
    .await;
    assert_eq!(
        deliver().await,
        json!([{
            "rootId":member.root_id,"sessionId":member.session_id,"detached":true,
            "turns":2,"user":"retry\nstop","result":"cancelled"
        }])
    );
    fx.shutdown().await;
}

#[tokio::test]
async fn adopted_session_blocked_only_by_live_runs_in_needs_you() {
    use maka_agent_facts::{
        durable::{
            BackendSpec, BlockerId, BlockerKind, Budget, ExternalTaskId, Fact, RunOrigin, RunSpec,
            SCHEMA_VERSION, Trigger, UnixMillis,
        },
        execution::{CollaborationMode, ModelBinding},
        executor::Selection as ExecutorSelection,
        input::RunInput,
        language::Language,
    };
    use maka_agent_state::{Admission, Change, ContentBlob};
    use maka_plugin_core::operation::OperationCleanup;

    let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { None }).await;
    let fx = Boundary::open(mock, true).await;
    fx.owner.stop_baka_wake().await;
    fx.mutate("openBaka", json!({})).await;
    let session = fx.create_session_with_tools("monitor", &[]).await;
    let resolved = fx.owner.session(&session).await.unwrap();

    let empty = ContentBlob::json(&json!({})).unwrap();
    let input = ContentBlob::json(&RunInput::Message {
        content: "check".to_owned().into(),
        request_fingerprint: None,
        source_messages: vec![],
    })
    .unwrap();
    let admit = |at: i64, external: bool| {
        let backend = if external {
            BackendSpec::Executor {
                selection: ExecutorSelection {
                    host_root_id: None,
                    executor: "external".into(),
                    settings: Default::default(),
                },
                descriptor: empty.reference().clone(),
            }
        } else {
            BackendSpec::Model {
                binding: ModelBinding {
                    host_root_id: None,
                    connection_id: "conn-1".into(),
                    connection_slug: "fixture".into(),
                    model: "fixture".into(),
                },
                descriptor: empty.reference().clone(),
            }
        };
        let spec = RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: session.clone(),
            owner: fx.owner.run_owner(),
            turn_id: Uuid::new_v4().to_string(),
            origin: RunOrigin::Local,
            trigger: Trigger::Message {
                message_id: format!("m_{at}_{}", Uuid::new_v4().simple()),
            },
            workspace: resolved.configuration.workspace.path.clone(),
            permission_basis: maka_sandbox::workspace::PermissionBasis {
                boundary_revision: 1,
                binding: resolved.configuration.binding,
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
        let blobs = vec![empty.clone(), input.clone()];
        let durable = fx.owner.durable.clone();
        async move {
            let admitted = durable
                .admit(Admission::new(spec, UnixMillis(at), blobs))
                .await
                .unwrap();
            (admitted.facts[0].run, admitted.head)
        }
    };

    let (failed_run, failed_head) = admit(1_000, true).await;
    let failed_claim = fx.owner.durable.claim(failed_run).await.unwrap();
    let task = ExternalTaskId::new();
    fx.owner
        .durable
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
                    UnixMillis(1_050),
                ),
                Change::new(Fact::ExternalTaskAdmitted { task }, UnixMillis(1_060)),
                Change::new(
                    Fact::ExternalTaskCleanupObserved {
                        task,
                        cleanup: OperationCleanup::Confirmed,
                    },
                    UnixMillis(1_070),
                ),
                Change::new(
                    Fact::Blocked {
                        blocker: BlockerId::new(),
                        reason: BlockerKind::ExternalTaskUnobservable {
                            descriptor: empty.reference().clone(),
                        },
                    },
                    UnixMillis(1_100),
                ),
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Failed,
                        diagnostic: Some("lost external task".into()),
                    },
                    UnixMillis(1_200),
                ),
            ],
            vec![empty.clone()],
        )
        .await
        .unwrap();

    let (completed_run, completed_head) = admit(2_000, false).await;
    let completed_claim = fx.owner.durable.claim(completed_run).await.unwrap();
    fx.owner
        .durable
        .append(
            &completed_claim,
            completed_head,
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis(2_100),
            )],
            vec![],
        )
        .await
        .unwrap();

    fx.mutate(
        "changeBakaWorkItem",
        json!({"kind":"adopt","sessionId":session}),
    )
    .await;

    let item = fx
        .owner
        .baka_work_items()
        .await
        .unwrap()
        .items
        .pop()
        .unwrap();
    assert_eq!(item.bucket, WorkBucket::Done);
    assert!(!item.members[0].waiting);
    assert!(!item.members[0].failed);

    let (live_run, live_head) = admit(3_000, false).await;
    let live_claim = fx.owner.durable.claim(live_run).await.unwrap();
    let live_head = fx
        .owner
        .durable
        .append(
            &live_claim,
            live_head,
            vec![Change::new(
                Fact::Blocked {
                    blocker: BlockerId::new(),
                    reason: BlockerKind::ExternalTaskUnobservable {
                        descriptor: empty.reference().clone(),
                    },
                },
                UnixMillis(3_100),
            )],
            vec![empty.clone()],
        )
        .await
        .unwrap()
        .head;

    let waiting_item = fx
        .owner
        .baka_work_items()
        .await
        .unwrap()
        .items
        .pop()
        .unwrap();
    assert_eq!(waiting_item.bucket, WorkBucket::NeedsYou);
    assert!(waiting_item.members[0].waiting);

    fx.owner
        .durable
        .append(
            &live_claim,
            live_head,
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis(3_200),
            )],
            vec![],
        )
        .await
        .unwrap();

    let after_terminal = fx
        .owner
        .baka_work_items()
        .await
        .unwrap()
        .items
        .pop()
        .unwrap();
    assert_eq!(after_terminal.bucket, WorkBucket::InProgress);
    assert!(!after_terminal.members[0].waiting);

    fx.shutdown().await;
}

#[tokio::test]
async fn in_progress_work_items_keep_stable_order_while_other_buckets_sort_by_updated_at() {
    use crate::owner::settings_test_support::reply;

    let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async {
        reply("progress")
    })
    .await;
    let fx = Boundary::open(mock, true).await;
    fx.owner.stop_baka_wake().await;
    let opened = fx.mutate("openBaka", json!({})).await;
    let manager = opened["sessionId"].as_str().unwrap();
    let writer = fx.owner.store.data_writer().unwrap();

    let older_local = fx.create_session_with_tools("older-local", &[]).await;
    let older_created =
        fx.query("observe", json!({"sessionId":older_local})).await["session"]["createdAt"]
            .as_u64()
            .unwrap();
    while now() <= older_created {
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    let newer_local = fx.create_session_with_tools("newer-local", &[]).await;
    let newer_created =
        fx.query("observe", json!({"sessionId":newer_local})).await["session"]["createdAt"]
            .as_u64()
            .unwrap();
    assert!(newer_created > older_created);

    for session_id in [&older_local, &newer_local] {
        let member = fx.owner.work_member(None, session_id).unwrap();
        let mut write = fx.owner.work_write().unwrap();
        fx.owner
            .stage_watch(
                &mut write,
                &member,
                None,
                Watch {
                    mode: WorkMode::Delegated,
                    adopted: false,
                    ..Default::default()
                },
                Cursor::default(),
            )
            .await
            .unwrap();
        writer.write(write).await.unwrap();
    }

    let bump_session = async |session_id: &str, message: &str| {
        let before =
            fx.query("observe", json!({"sessionId":session_id})).await["session"]["updatedAt"]
                .as_u64()
                .unwrap();
        while now() <= before {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        let sent = fx
            .send(
                session_id,
                json!({"message": message, "backend": fx.backend()}),
            )
            .await;
        fx.wait_done(session_id, &sent).await;
        fx.wait_idle(session_id).await;
    };

    let in_progress_ids = async || {
        fx.owner
            .baka_work_items()
            .await
            .unwrap()
            .items
            .into_iter()
            .filter(|item| item.bucket == WorkBucket::InProgress)
            .map(|item| item.members[0].session_id.clone())
            .collect::<Vec<_>>()
    };

    assert_eq!(in_progress_ids().await, Vec::<String>::new());
    bump_session(&older_local, "older-local-start").await;
    bump_session(&newer_local, "newer-local-start").await;
    assert_eq!(
        in_progress_ids().await,
        vec![newer_local.clone(), older_local.clone()]
    );

    bump_session(&older_local, "older-local-tick-1").await;
    let snapshot = fx.owner.baka_work_items().await.unwrap();
    let older_item = snapshot
        .items
        .iter()
        .find(|item| item.members[0].session_id == older_local)
        .unwrap();
    let newer_item = snapshot
        .items
        .iter()
        .find(|item| item.members[0].session_id == newer_local)
        .unwrap();
    assert!(older_item.members[0].updated_at > newer_item.members[0].updated_at);
    assert_eq!(
        in_progress_ids().await,
        vec![newer_local.clone(), older_local.clone()]
    );

    bump_session(&newer_local, "newer-local-tick-1").await;
    assert_eq!(
        in_progress_ids().await,
        vec![newer_local.clone(), older_local.clone()]
    );

    bump_session(&older_local, "older-local-tick-2").await;
    assert_eq!(
        in_progress_ids().await,
        vec![newer_local.clone(), older_local.clone()]
    );

    let stage_remote = async |label: &str,
                              created_at: u64,
                              updated_at: u64,
                              working: bool,
                              waiting: bool,
                              adopted: bool| {
        let member = WorkMemberRef {
            root_id: "b".repeat(64),
            session_id: format!("{}{label}", fx.owner.prefix),
        };
        let watch = Watch {
            mode: WorkMode::Delegated,
            adopted,
            created_at,
            remote: Some(RemoteWork {
                binding_id: Uuid::new_v4(),
                manager_session_id: manager.into(),
                version: 1,
                snapshot: WorkSnapshot {
                    member: WorkMember {
                        root_id: member.root_id.clone(),
                        session_id: member.session_id.clone(),
                        title: label.into(),
                        adopted,
                        archived: false,
                        working,
                        waiting,
                        failed: false,
                        preview: None,
                        updated_at,
                    },
                    output_sequence: 1,
                    run: None,
                    terminal: None,
                    summary: None,
                    interaction: None,
                },
            }),
            ..Default::default()
        };
        let mut write = fx.owner.work_write().unwrap();
        fx.owner
            .stage_watch(&mut write, &member, None, watch, Cursor::default())
            .await
            .unwrap();
        writer.write(write).await.unwrap();
        member
    };

    let remote_older = stage_remote("remote_older", 1_000, 9_000, true, false, false).await;
    let remote_newer = stage_remote("remote_newer", 2_000, 3_000, true, false, false).await;
    let needs_older_updated = stage_remote("needs_old", 2_000, 4_000, false, true, true).await;
    let needs_newer_updated = stage_remote("needs_new", 1_000, 9_500, false, true, true).await;
    let done_older_updated = stage_remote("done_old", 2_000, 3_500, false, false, true).await;
    let done_newer_updated = stage_remote("done_new", 1_000, 8_500, false, false, true).await;

    let snapshot = fx.owner.baka_work_items().await.unwrap();
    let ids_in = |bucket: WorkBucket| {
        snapshot
            .items
            .iter()
            .filter(|item| item.bucket == bucket)
            .map(|item| item.members[0].session_id.clone())
            .collect::<Vec<_>>()
    };

    assert_eq!(
        ids_in(WorkBucket::InProgress),
        vec![
            newer_local.clone(),
            older_local.clone(),
            remote_newer.session_id,
            remote_older.session_id,
        ]
    );
    assert_eq!(
        ids_in(WorkBucket::NeedsYou),
        vec![
            needs_newer_updated.session_id,
            needs_older_updated.session_id
        ]
    );
    assert_eq!(
        ids_in(WorkBucket::Done),
        vec![done_newer_updated.session_id, done_older_updated.session_id]
    );

    let legacy_group_id = "work_legacy_group";
    let legacy_watch_key = watch_key(&older_local);
    let (older_rev, mut older_watch) = fx
        .owner
        .baka
        .read::<Watch>(&legacy_watch_key)
        .await
        .unwrap();
    older_watch.as_mut().unwrap().work_item_id = Some(legacy_group_id.into());
    let older_ref = fx.owner.work_member(None, &older_local).unwrap();
    let legacy_record_json = json!({
        "id": legacy_group_id,
        "title": "Legacy group",
        "mode": "delegated",
        "statusOverride": null,
        "members": [older_ref],
        "choiceIds": {},
        "mutedNeedsYou": false,
        "updatedAt": 99_999_999_999_999u64
    });
    let mut write = fx.owner.work_write().unwrap();
    write
        .put(legacy_watch_key, older_rev, older_watch.as_ref().unwrap())
        .unwrap();
    write
        .put(
            format!("{ITEMS}{legacy_group_id}"),
            None,
            &serde_json::from_value::<WorkItemRecord>(legacy_record_json).unwrap(),
        )
        .unwrap();
    writer.write(write).await.unwrap();

    let after_legacy = fx.owner.baka_work_items().await.unwrap();
    let in_progress_after: Vec<_> = after_legacy
        .items
        .iter()
        .filter(|item| item.bucket == WorkBucket::InProgress)
        .map(|item| item.id.as_str())
        .collect();
    let newer_local_id = fx
        .owner
        .work_member(None, &newer_local)
        .unwrap()
        .qualified_id();
    assert_eq!(
        in_progress_after[..2],
        [newer_local_id.as_str(), legacy_group_id]
    );

    fx.shutdown().await;
}

#[tokio::test]
async fn group_work_freezes_legacy_created_at_when_removing_earliest_member() {
    let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async {
        crate::owner::settings_test_support::reply("done")
    })
    .await;
    let fx = Boundary::open(mock, true).await;
    fx.owner.stop_baka_wake().await;
    let opened = fx.mutate("openBaka", json!({})).await;
    let baka = opened["sessionId"].as_str().unwrap();
    let writer = fx.owner.store.data_writer().unwrap();

    let create_after = async |title: &str, prev: u64| {
        while now() <= prev {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        let id = fx.create_session_with_tools(title, &[]).await;
        let created = fx.query("observe", json!({"sessionId": id})).await["session"]["createdAt"]
            .as_u64()
            .unwrap();
        assert!(created > prev);
        let sent = fx
            .send(&id, json!({"message": "start", "backend": fx.backend()}))
            .await;
        fx.wait_done(&id, &sent).await;
        fx.wait_idle(&id).await;
        (id, created)
    };

    let (earliest, t1) = create_after("earliest", 0).await;
    let (middle, t2) = create_after("middle", t1).await;
    let (latest, _t3) = create_after("latest", t2).await;

    let legacy_group_id = "work_legacy_multi";
    let earliest_ref = fx.owner.work_member(None, &earliest).unwrap();
    let middle_ref = fx.owner.work_member(None, &middle).unwrap();
    let latest_ref = fx.owner.work_member(None, &latest).unwrap();

    for (session_id, work_item_id) in [
        (&earliest, Some(legacy_group_id)),
        (&middle, None),
        (&latest, Some(legacy_group_id)),
    ] {
        let legacy_watch: Watch = serde_json::from_value(json!({
            "mode": "delegated",
            "adopted": false,
            "workItemId": work_item_id,
            "report": "idle"
        }))
        .unwrap();
        assert_eq!(legacy_watch.created_at, 0);
        let member = fx.owner.work_member(None, session_id).unwrap();
        let mut write = fx.owner.work_write().unwrap();
        fx.owner
            .stage_watch(&mut write, &member, None, legacy_watch, Cursor::default())
            .await
            .unwrap();
        writer.write(write).await.unwrap();
    }

    let legacy_record: WorkItemRecord = serde_json::from_value(json!({
        "id": legacy_group_id,
        "title": "Legacy multi",
        "mode": "delegated",
        "statusOverride": null,
        "members": [earliest_ref.clone(), latest_ref.clone()],
        "choiceIds": {},
        "mutedNeedsYou": false,
        "updatedAt": 99_999_999_999_999u64
    }))
    .unwrap();
    assert_eq!(legacy_record.created_at, 0);
    let mut write = fx.owner.work_write().unwrap();
    write
        .put(format!("{ITEMS}{legacy_group_id}"), None, &legacy_record)
        .unwrap();
    writer.write(write).await.unwrap();

    let in_progress_ids = async || {
        fx.owner
            .baka_work_items()
            .await
            .unwrap()
            .items
            .into_iter()
            .filter(|item| item.bucket == WorkBucket::InProgress)
            .map(|item| item.id)
            .collect::<Vec<_>>()
    };

    assert_eq!(
        in_progress_ids().await,
        vec![middle_ref.qualified_id(), legacy_group_id.to_owned()]
    );

    let (returned_id, write) = fx
        .owner
        .group_work(
            WorkGroup {
                id: Some(legacy_group_id.into()),
                title: "Legacy multi".into(),
                member_session_ids: vec![latest.clone()],
                choice_ids: vec![],
                blocked: false,
            },
            baka,
        )
        .await
        .unwrap();
    assert_eq!(returned_id, legacy_group_id);
    writer.write(write).await.unwrap();

    let (_, persisted) = fx
        .owner
        .baka
        .read::<WorkItemRecord>(&format!("{ITEMS}{legacy_group_id}"))
        .await
        .unwrap();
    assert_eq!(persisted.unwrap().created_at, t1);
    assert_eq!(
        in_progress_ids().await,
        vec![
            middle_ref.qualified_id(),
            earliest_ref.qualified_id(),
            legacy_group_id.to_owned(),
        ]
    );

    let (promoted_id, write) = fx
        .owner
        .group_work(
            WorkGroup {
                id: Some(earliest.clone()),
                title: "Promoted local".into(),
                member_session_ids: vec![earliest.clone(), middle.clone()],
                choice_ids: vec![],
                blocked: false,
            },
            baka,
        )
        .await
        .unwrap();
    writer.write(write).await.unwrap();
    let (_, promoted) = fx
        .owner
        .baka
        .read::<WorkItemRecord>(&format!("{ITEMS}{promoted_id}"))
        .await
        .unwrap();
    assert_eq!(promoted.unwrap().created_at, t1);

    let (_, write) = fx
        .owner
        .group_work(
            WorkGroup {
                id: Some(promoted_id.clone()),
                title: "Promoted local".into(),
                member_session_ids: vec![middle.clone()],
                choice_ids: vec![],
                blocked: false,
            },
            baka,
        )
        .await
        .unwrap();
    writer.write(write).await.unwrap();
    let (_, promoted_after) = fx
        .owner
        .baka
        .read::<WorkItemRecord>(&format!("{ITEMS}{promoted_id}"))
        .await
        .unwrap();
    assert_eq!(promoted_after.unwrap().created_at, t1);

    let adopted_session = fx.create_session_with_tools("adopted", &[]).await;
    let adopted_created = fx
        .query("observe", json!({"sessionId": adopted_session}))
        .await["session"]["createdAt"]
        .as_u64()
        .unwrap();
    fx.mutate(
        "changeBakaWorkItem",
        json!({"kind": "adopt", "sessionId": adopted_session}),
    )
    .await;
    let (_, adopted_watch) = fx
        .owner
        .baka
        .read::<Watch>(&watch_key(&adopted_session))
        .await
        .unwrap();
    assert_eq!(adopted_watch.unwrap().created_at, adopted_created);

    fx.shutdown().await;
}
