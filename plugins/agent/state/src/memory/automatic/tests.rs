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
use crate::{
    Admission, ContentBlob,
    memory::extraction::{Guard, Page},
    queue,
};
use maka_agent_facts::{
    durable::{Fact, RecordedFact, SCHEMA_VERSION, StepId},
    event::RunInput,
    input::{DeliveredMessage, MessageInput},
    message::{MessageDisposition, Placement, RootSourceMessage},
};
use maka_plugin_core::composition::InstanceId;
use maka_sandbox::workspace::BindingStamp;
use serde_json::json;

fn open_database(path: &std::path::Path) -> Connection {
    let db = Connection::open(path).unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON").unwrap();
    let migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(crate::MIGRATIONS)
        .copied()
        .collect();
    maka_event_log::migration::run(&db, &migrations).unwrap();
    db
}

fn message(id: &str, text: &str, disposition: MessageDisposition) -> (ContentBlob, ContentBlob) {
    let text = MessageInput::from(text);
    let message = RootSourceMessage {
        message: DeliveredMessage {
            message_id: id.into(),
            content: text.clone(),
            submitted_content_digest: ContentBlob::json(&text).unwrap().reference().digest.clone(),
            origin: None,
        },
        unprepared_content: text.clone(),
        submitted_placement: Placement::CurrentTurn,
        disposition,
        submitted_intent: None,
        from_channel: false,
    };
    let original = ContentBlob::json(&message).unwrap();
    let input = ContentBlob::json(&RunInput::Message {
        content: text,
        request_fingerprint: None,
        source_messages: vec![message],
    })
    .unwrap();
    (original, input)
}

fn admit_message(db: &Connection, initially_enabled: bool) -> (RunId, RunSpec) {
    let owner = RunOwner {
        deployment: Uuid::new_v4(),
        namespace: InstanceId(vec![Uuid::new_v4()]),
    };
    let basis = PermissionBasis {
        boundary_revision: 0,
        binding: BindingStamp {
            id: Uuid::new_v4(),
            permission_epoch: 0,
        },
    };
    let session = "checkpoint-session";
    let configuration = json!({"workspace":{"id":basis.binding.id,"permissionEpochAtAttach":0,"metadataEpochAtAttach":0}, "boundary_revision":0, "backend":{"kind":"model"}});
    db.execute(
        "INSERT INTO workspace_bindings VALUES(?1,'scope','digest','{}',0,0)",
        [basis.binding.id.to_string()],
    )
    .unwrap();
    db.execute("INSERT INTO session_control(id,fingerprint,revision,created_at,updated_at,archived,configuration) VALUES(?1,'fingerprint',1,0,0,0,?2)", params![session,configuration.to_string()]).unwrap();
    db.execute("INSERT INTO session_creations(session_id,creation_id,fingerprint,ready) VALUES(?1,'creation','fingerprint',1)", [session]).unwrap();
    let grant = Set {
        owner: owner.clone(),
        session: session.into(),
        master_epoch: 0,
        selection: Selection::Enable("project".into(), basis),
        authority: std::sync::Arc::new(()),
    };
    let epoch = initially_enabled.then(|| grant.execute(db).unwrap().value.epoch);
    let (original, input) = message(
        "msg",
        "Use short review notes.",
        MessageDisposition::TurnStarted,
    );
    let other = ContentBlob::json(&json!({})).unwrap();
    let reference = other.reference();
    let spec: RunSpec = serde_json::from_value(json!({
        "schemaVersion": SCHEMA_VERSION, "sessionId": session, "owner": owner, "turnId": "turn",
        "origin": {"kind":"local"}, "trigger": {"kind":"message", "message_id":"msg"},
        "workspace": "/", "permissionBasis": basis,
        "permissionCeiling": {"sandbox":{"kind":"disabled"}, "approval":{"kind":"never"}},
        "backend":{"kind":"model","binding":{"connection_id":"account","connection_slug":"local","model":"model"},"descriptor":reference},
        "collaboration":"agent", "language":"en", "toolDiscovery":false, "memoryAdmission":"enabled",
        "automaticMemoryEpoch":epoch, "systemPrompt":reference, "toolSelection":reference,
        "input":input.reference(), "budget":{"retries":0}
    })).unwrap();
    other.store(db).unwrap();
    let request = submit(
        db,
        &spec,
        "msg",
        original,
        input,
        queue::Placement::Followup,
    );
    let admission =
        Admission::new(spec.clone(), UnixMillis(1), vec![]).with_queue(queue::Consume {
            session: session.into(),
            requests: vec![request],
            expected_revision: 1,
        });
    let run = admission.run();
    crate::sql::admit(db, admission).unwrap();
    (run, spec)
}

fn submit(
    db: &Connection,
    spec: &RunSpec,
    id: &str,
    original: ContentBlob,
    input: ContentBlob,
    placement: queue::Placement,
) -> queue::RequestId {
    let request_id = queue::RequestId(id.into());
    let request = queue::PreparedRequest {
        id: request_id.clone(),
        message_id: id.into(),
        spec: spec.clone(),
        enqueue_memory_epoch: spec.automatic_memory_epoch,
        source: original.reference().clone(),
        resources: spec.tool_selection.clone(),
        required_tools: Default::default(),
    };
    let command = queue::QueueCommand {
        id: FactId::new(),
        at: UnixMillis(1),
        expected_revision: 0,
        edit: queue::QueueEdit::Enqueue {
            request: Box::new(request),
            placement,
        },
    };
    queue::PreparedEnqueue {
        session: spec.session_id.clone(),
        command,
        contents: vec![original, input],
        followup: None,
    }
    .execute_with_current_revision(db)
    .unwrap();
    request_id
}

fn claim(db: &Connection, owner: &RunOwner) -> Work {
    let plan = Ready {
        stop: CancellationToken::new(),
        owner: owner.clone(),
        now: 5,
    }
    .execute(db)
    .unwrap()
    .unwrap();
    plan.execute(db).unwrap().value.unwrap()
}

fn indexed_guard(db: &Connection, work: &Work) -> Result<Guard, StoreError> {
    let cut = &work.cut;
    let tx = db.unchecked_transaction()?;
    crate::recall::index::catch_up_session_step(
        &tx,
        &cut.owner,
        &serde_json::to_string(&cut.owner)?,
        &cut.session,
        Some(cut.through_sequence),
    )
    .map_err(crate::recall::index::CatchUpError::into_store)?;
    tx.commit()?;
    Ok(Guard {
        cut: cut.clone(),
        after: work.after,
        automatic: Some(work.source()),
        background_steering_basis: Some(work.permission_basis),
    })
}

fn read_messages(db: &Connection, work: &Work) -> Result<Vec<String>, StoreError> {
    Ok(Page {
        guard: indexed_guard(db, work)?,
        before: None,
        max_text_bytes: 4096,
    }
    .execute(db)?
    .sources
    .into_iter()
    .map(|source| source.text)
    .collect())
}

fn index_fact(db: &Connection, run: RunId, spec: &RunSpec, revision: u64, fact: Fact) -> FactId {
    let record = RecordedFact {
        schema_version: SCHEMA_VERSION,
        id: FactId::new(),
        run,
        revision,
        at: UnixMillis(2),
        fact,
    };
    let blob = ContentBlob::json(&record).unwrap();
    let content = blob.store(db).unwrap();
    db.execute("INSERT INTO agent_facts(id,run,revision,schema_version,at,body_content_id) VALUES(?1,?2,?3,1,2,?4)",params![record.id.to_string(),run.to_string(),revision,content]).unwrap();
    let sequence = db.last_insert_rowid() as u64;
    crate::session_history::index_new_fact(
        db,
        spec,
        &serde_json::to_string(&spec.owner).unwrap(),
        1,
        sequence,
        &blob.reference().digest,
        &record,
        None,
        None,
        &mut None,
    )
    .unwrap();
    record.id
}

fn index_checkpoint(
    db: &Connection,
    run: RunId,
    spec: &RunSpec,
    revision: u64,
    cut: &HistoryCut,
) -> Checkpoint {
    let capture = ContentBlob::json(&maka_agent_facts::history_snapshot::RequestSource {
        cut: cut.clone(),
        current: cut.clone(),
        current_revision: revision - 1,
    })
    .unwrap();
    let baseline = ContentBlob::json(&json!({
        "sourceCapture":capture.reference(), "checkpoint":{
            "mode":{"kind":"mid_turn","anchor_event_id":"anchor"},
            "covered_through":cut.through_sequence,"source_digest":capture.reference().digest,
            "summary":{"text":"Unsupported claim in a summary"},"summary_step_id":StepId::new()
        }
    }))
    .unwrap();
    for blob in [&capture, &baseline] {
        db.execute(
            "INSERT INTO agent_content_pins(run,content_id) VALUES(?,?)",
            params![run.to_string(), blob.store(db).unwrap()],
        )
        .unwrap();
    }
    let id = index_fact(
        db,
        run,
        spec,
        revision,
        Fact::ContextCompacted {
            baseline: baseline.reference().clone(),
        },
    );
    Checkpoint {
        id,
        cut: cut.clone(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pending_checkpoint_survives_shutdown_and_database_faults_before_claim() {
    use maka_event_log::{
        RootStore,
        root::{ROOT_DATABASE, RootNamespaces, RootOwner},
    };
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("root");
    let namespaces = RootNamespaces {
        ownership: temp.path().join("owners"),
        control: temp.path().join("control"),
    };
    let owner = std::sync::Arc::new(RootOwner::create(&path, &namespaces).unwrap());
    let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(crate::MIGRATIONS)
        .copied()
        .collect();
    let root = RootStore::open(owner, &catalog).await.unwrap();
    let writer = root.data_writer().unwrap();
    let db = open_database(&path.join(ROOT_DATABASE));
    let (run, spec) = admit_message(&db, true);
    index_fact(
        &db,
        run,
        &spec,
        2,
        Fact::SessionTitleFailed {
            cause: maka_agent_facts::diagnostics::TitleFailureCause::EmptyOutput,
        },
    );
    let cut = crate::session_history::capture_at(&db, &spec.owner, &spec.session_id, None).unwrap();
    let marker = index_checkpoint(&db, run, &spec, 3, &cut);
    assert!(checkpoint(&db, run, &spec, run, marker, 0, UnixMillis(5)).unwrap());
    let ready = |stop| Ready {
        owner: spec.owner.clone(),
        now: 5,
        stop,
    };
    let stop = CancellationToken::new();
    let plan = writer.query(ready(stop.clone())).await.unwrap().unwrap();
    assert!(plan.first_source.unwrap() < cut.through_sequence);
    let fit = || plan.fit(cut.through_sequence, 4096);

    db.execute_batch("ALTER TABLE agent_recall_heads RENAME TO unavailable_heads")
        .unwrap();
    let err = fit().resolve(&writer).await.unwrap_err();
    assert!(matches!(err.underlying(), StoreError::Sqlite(_)), "{err}");
    db.execute_batch("ALTER TABLE unavailable_heads RENAME TO agent_recall_heads")
        .unwrap();
    assert_eq!(
        fit().resolve(&writer).await.unwrap(),
        Some(cut.through_sequence)
    );

    db.execute_batch("ALTER TABLE agent_recall_gaps RENAME TO unavailable_gaps")
        .unwrap();
    let err = fit().resolve(&writer).await.unwrap_err();
    assert!(matches!(err.underlying(), StoreError::Sqlite(_)), "{err}");
    db.execute_batch("ALTER TABLE unavailable_gaps RENAME TO agent_recall_gaps")
        .unwrap();

    stop.cancel();
    assert!(fit().resolve(&writer).await.is_err());
    assert!(writer.write(plan).await.unwrap().is_none());
    let untouched: bool = db.query_row(
        "SELECT attempts=0 AND claimed=0 AND work_operation IS NULL AND pending_through=?2
         AND settled_through=0 AND NOT EXISTS (SELECT 1 FROM agent_memory_automatic_receipts WHERE session=?1 AND operation IS NOT NULL)
         FROM agent_memory_automatic_sessions WHERE session=?1",
        params![spec.session_id, cut.through_sequence], |r| r.get(0)
    ).unwrap();
    assert!(untouched);
    drop(db);
    drop(writer);
    root.close().await.unwrap();
    let reopened = std::sync::Arc::new(RootOwner::open_existing(&path, &namespaces).unwrap());
    let root = RootStore::open(reopened, &catalog).await.unwrap();
    let writer = root.data_writer().unwrap();
    let fresh = writer
        .query(ready(CancellationToken::new()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        fresh
            .fit(cut.through_sequence, 4096)
            .resolve(&writer)
            .await
            .unwrap(),
        Some(cut.through_sequence)
    );
    let work = writer.write(fresh).await.unwrap().unwrap();
    assert_eq!((work.attempt, work.cut), (1, cut));
    root.close().await.unwrap();
}

#[test]
fn checkpoint_coverage_reopens_and_preserves_the_in_flight_range() {
    for warm in [true, false] {
        check_reopened_coverage(warm);
    }
}

fn check_reopened_coverage(warm: bool) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("state.sqlite");
    let db = open_database(&path);
    let (run, spec) = admit_message(&db, true);
    let owner = spec.owner.clone();
    let session = spec.session_id.clone();
    let now = UnixMillis(5);
    let filler = Fact::SessionTitleFailed {
        cause: maka_agent_facts::diagnostics::TitleFailureCause::EmptyOutput,
    };
    for revision in 2..=66 {
        index_fact(&db, run, &spec, revision, filler.clone());
    }
    let cut = crate::session_history::capture_at(&db, &owner, &session, None).unwrap();
    let tx = db.unchecked_transaction().unwrap();
    let marker = index_checkpoint(&tx, run, &spec, 67, &cut);
    assert!(!checkpoint(&tx, run, &spec, run, marker.clone(), 1, now).unwrap());
    assert!(checkpoint(&tx, run, &spec, run, marker.clone(), 0, now).unwrap());
    assert!(!checkpoint(&tx, run, &spec, run, marker.clone(), 0, now).unwrap());
    tx.commit().unwrap();
    drop(db);
    let db = open_database(&path);
    let first = claim(&db, &owner);
    assert_eq!(
        (first.after, first.cut.through_sequence),
        (0, FACTS_PER_CHUNK as u64)
    );
    if warm {
        assert_eq!(
            read_messages(&db, &first).unwrap(),
            ["Use short review notes."]
        );
    }
    let mark = Mark {
        run,
        project: "project".into(),
        master_epoch: 0,
        authority: std::sync::Arc::new(()),
    };
    assert!(mark.execute(&db).unwrap().value);
    let finished = Fact::RunTerminated {
        terminal: Terminal::Completed,
        diagnostic: None,
    };
    index_fact(&db, run, &spec, 68, finished);
    let seq = crate::session_history::capture_at(&db, &owner, &session, None)
        .unwrap()
        .through_sequence;
    assert!(terminate(&db, run, &Terminal::Completed, seq, now.0).unwrap());
    assert!(!checkpoint(&db, run, &spec, run, marker.clone(), 0, now).unwrap());
    db.execute(
        "DELETE FROM agent_queue_content_pins WHERE session=? AND request='msg'",
        [&session],
    )
    .unwrap();
    let error = read_messages(&db, &first).unwrap_err();
    let reason = crate::memory::extraction::automatic_source_cause(&error)
        .expect("missing retained source")
        .to_string();
    assert!(
        reason.contains(if warm {
            "evidence content missing"
        } else {
            "not retained"
        }),
        "{reason}"
    );
    let fail = |work| {
        Finish {
            work,
            outcome: FinishOutcome::Failed {
                reason: reason.clone(),
                retry_at: 5,
            },
        }
        .execute(&db)
        .unwrap()
    };
    fail(first.clone());
    let retry = claim(&db, &owner);
    assert_eq!(
        (retry.operation, &retry.cut, retry.attempt),
        (first.operation, &first.cut, 2)
    );
    assert!(read_messages(&db, &retry).is_err());
    fail(retry);
    let next = claim(&db, &owner);
    assert_eq!(
        (next.after, next.cut.through_sequence),
        (first.cut.through_sequence, seq)
    );
    assert!(read_messages(&db, &next).unwrap().is_empty());
    let status = Status {
        owner,
        session,
        master_epoch: 0,
        before_sequence: None,
    }
    .execute(&db)
    .unwrap()
    .0;
    assert_eq!(status.receipts.len(), 1);
    assert!(matches!(
        status.receipts[0].outcome,
        AutomaticMemoryOutcome::Failed { .. }
    ));
    assert_eq!(status.settled_through, first.cut.through_sequence);
}

#[test]
fn disabling_without_an_inheritable_session_is_idempotent() {
    let db = open_database(std::path::Path::new(":memory:"));
    let (_, spec) = admit_message(&db, false);
    let disable = |initial| Set {
        owner: spec.owner.clone(),
        session: spec.session_id.clone(),
        master_epoch: 1,
        selection: Selection::Disable(initial),
        authority: std::sync::Arc::new(()),
    };
    let excluded = disable(None).execute(&db).unwrap();
    assert!(!excluded.value.enabled && !excluded.changed);
    for patch in [
        json!({"tools":[]}),
        json!({"tools":null,"backend":{"kind":"executor"}}),
        json!({"backend":{"kind":"model"},"incognito":true}),
    ] {
        db.execute(
            "UPDATE session_control SET configuration=json_patch(configuration,?1) WHERE id=?2",
            params![patch.to_string(), spec.session_id],
        )
        .unwrap();
        for _ in 0..2 {
            let result = disable(Some(spec.permission_basis)).execute(&db).unwrap();
            assert!(!result.value.enabled && !result.changed);
            assert_eq!(result.value.epoch, 0);
        }
    }
}

#[test]
fn global_grants_fence_old_history_and_a_concurrent_session_opt_out() {
    let temp = tempfile::tempdir().unwrap();
    let db = open_database(&temp.path().join("state.sqlite"));
    let (_, spec) = admit_message(&db, false);
    let history =
        crate::session_history::capture_at(&db, &spec.owner, &spec.session_id, None).unwrap();
    let change = |master_epoch, selection| Set {
        owner: spec.owner.clone(),
        session: spec.session_id.clone(),
        master_epoch,
        selection,
        authority: std::sync::Arc::new(()),
    };
    let inherit = || Selection::Inherit("project".into(), spec.permission_basis);
    let in_flight = change(1, inherit());
    let disabled = change(1, Selection::Disable(Some(spec.permission_basis)))
        .execute(&db)
        .unwrap()
        .value;
    assert!(!disabled.enabled);
    drop(db);
    let db = open_database(&temp.path().join("state.sqlite"));
    let repeated = change(1, Selection::Disable(Some(spec.permission_basis)))
        .execute(&db)
        .unwrap();
    assert!(!repeated.changed && !repeated.value.enabled);
    assert_eq!(repeated.value.epoch, disabled.epoch);
    let stale = in_flight.execute(&db).unwrap();
    assert!(!stale.changed && !stale.value.enabled);
    assert_eq!(stale.value.epoch, disabled.epoch);

    let resumed = change(3, inherit()).execute(&db).unwrap().value;
    assert!(resumed.enabled);
    assert!(resumed.epoch > disabled.epoch);
    assert_eq!(resumed.settled_through, history.through_sequence);
    assert_eq!(resumed.receipts.len(), 1);
    assert!(matches!(
        resumed.receipts[0].outcome,
        AutomaticMemoryOutcome::Skipped { .. }
    ));
    assert!(in_flight.execute(&db).is_err());
    let duplicate = change(3, inherit()).execute(&db).unwrap();
    assert!(!duplicate.changed);
    assert_eq!(duplicate.value.epoch, resumed.epoch);
}

#[test]
fn inherited_memory_resumes_after_a_temporary_executor_without_replaying_history() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("state.sqlite");
    let db = open_database(&path);
    let (_, spec) = admit_message(&db, false);
    db.execute(
        "UPDATE session_control SET configuration=json_remove(configuration,'$.backend') WHERE id=?1",
        [&spec.session_id],
    ).unwrap();
    let change = |selection| Set {
        owner: spec.owner.clone(),
        session: spec.session_id.clone(),
        master_epoch: 1,
        selection,
        authority: std::sync::Arc::new(()),
    };
    let inherit = || change(Selection::Inherit("project".into(), spec.permission_basis));
    let initial = inherit().execute(&db).unwrap().value;
    assert!(initial.enabled);

    let (_, input) = message(
        "external",
        "Only for this executor.",
        MessageDisposition::TurnStarted,
    );
    let mut external = spec.clone();
    external.turn_id = "external".into();
    external.trigger = Trigger::Message {
        message_id: "external".into(),
    };
    external.input = input.reference().clone();
    external.memory_admission = maka_agent_facts::memory::MemoryAdmission::Excluded;
    external.backend = BackendSpec::Executor {
        selection: maka_agent_facts::executor::Selection {
            host_root_id: None,
            executor: "external".into(),
            settings: Default::default(),
        },
        descriptor: spec.system_prompt.clone(),
    };
    crate::sql::admit(&db, Admission::new(external, UnixMillis(2), vec![input])).unwrap();
    drop(db);
    let db = open_database(&path);
    let state = || {
        SendState {
            owner: spec.owner.clone(),
            session: spec.session_id.clone(),
        }
        .execute(&db)
        .unwrap()
        .1
        .unwrap()
    };
    let revoked = state();
    assert!(!revoked.enabled && revoked.master_epoch != 1);
    assert!(revoked.epoch > initial.epoch);
    let cut = crate::session_history::capture_at(&db, &spec.owner, &spec.session_id, None).unwrap();
    assert!(cut.through_sequence > initial.settled_through);
    assert!(
        change(Selection::Enable("project".into(), spec.permission_basis))
            .execute(&db)
            .is_err()
    );
    let resumed = inherit().execute(&db).unwrap().value;
    assert!(resumed.enabled && resumed.epoch > revoked.epoch);
    assert_eq!(resumed.settled_through, cut.through_sequence);
    assert_eq!(resumed.receipts[0].through_sequence, cut.through_sequence);
    assert!(matches!(
        resumed.receipts[0].outcome,
        AutomaticMemoryOutcome::Skipped { .. }
    ));

    let (original, input) = message(
        "back",
        "Keep comments brief.",
        MessageDisposition::TurnStarted,
    );
    let mut local = spec.clone();
    local.turn_id = "back".into();
    local.trigger = Trigger::Message {
        message_id: "back".into(),
    };
    local.input = input.reference().clone();
    local.automatic_memory_epoch = Some(resumed.epoch);
    let request = submit(
        &db,
        &local,
        "back",
        original,
        input,
        queue::Placement::Followup,
    );
    let admission = Admission::new(local, UnixMillis(3), vec![]).with_queue(queue::Consume {
        session: spec.session_id.clone(),
        requests: vec![request],
        expected_revision: 3,
    });
    let run = admission.run();
    crate::sql::admit(&db, admission).unwrap();
    let mark = Mark {
        run,
        project: "project".into(),
        master_epoch: 1,
        authority: std::sync::Arc::new(()),
    };
    assert!(mark.execute(&db).unwrap().value);
    db.execute(
        "UPDATE workspace_bindings SET permission_epoch=permission_epoch+1 WHERE id=?1",
        [spec.permission_basis.binding.id.to_string()],
    )
    .unwrap();
    assert!(inherit().execute(&db).is_err());
    let basis = current_basis(&db, &spec.session_id).unwrap().unwrap();
    let rebound = || change(Selection::Inherit("project".into(), basis));
    let fresh = rebound().execute(&db).unwrap().value;
    let tail =
        crate::session_history::capture_at(&db, &spec.owner, &spec.session_id, None).unwrap();
    assert!(fresh.enabled && fresh.epoch > resumed.epoch);
    assert_eq!(fresh.settled_through, tail.through_sequence);
    assert!(!mark.execute(&db).unwrap().value);

    let disabled = change(Selection::Disable(None)).execute(&db).unwrap().value;
    assert!(!disabled.enabled);
    assert_eq!(state().master_epoch, 1);
    assert!(!rebound().execute(&db).unwrap().value.enabled);
}

#[test]
fn checkpoint_uses_steering_granted_after_its_host_run_opened() {
    for initially_enabled in [false, true] {
        check_steering_after_grant_change(initially_enabled);
    }
}

fn check_steering_after_grant_change(initially_enabled: bool) {
    let temp = tempfile::tempdir().unwrap();
    let db = open_database(&temp.path().join("state.sqlite"));
    let (run, host) = admit_message(&db, initially_enabled);
    let session = &host.session_id;
    let owner = &host.owner;
    let previous = crate::session_history::capture_at(&db, owner, session, None).unwrap();
    let next_policy = Set {
        owner: owner.clone(),
        session: session.clone(),
        master_epoch: 2,
        selection: Selection::Enable("project".into(), host.permission_basis),
        authority: std::sync::Arc::new(()),
    };
    let epoch = next_policy.execute(&db).unwrap().value.epoch;
    assert_ne!(host.automatic_memory_epoch, Some(epoch));
    let late_marker = index_checkpoint(&db, run, &host, 2, &previous);
    assert!(!checkpoint(&db, run, &host, run, late_marker, 2, UnixMillis(2)).unwrap());
    let (original, input) = message(
        "steer",
        "Keep diagrams editable.",
        MessageDisposition::Steering,
    );
    let source = original.reference().clone();
    let target_head = crate::Head::from(&crate::sql::load(&db, run, &[], false).unwrap());
    let mut queued = host.clone();
    queued.input = input.reference().clone();
    queued.trigger = Trigger::Message {
        message_id: "steer".into(),
    };
    queued.automatic_memory_epoch = Some(epoch);
    let request_id = submit(
        &db,
        &queued,
        "steer",
        original,
        input,
        queue::Placement::Steering {
            run,
            expected_head: target_head,
        },
    );
    let step = StepId::new();
    let BackendSpec::Model { binding, .. } = &host.backend else {
        unreachable!()
    };
    let blob = &host.system_prompt;
    let req = ContentBlob::json(&json!({
        "schemaVersion":SCHEMA_VERSION, "step":step,
        "composition":{"surface":blob,"dynamicContext":[],"toolCatalogDigest":blob.digest},
        "sourceCapture":blob,"sourceDigest":blob.digest,"effectiveSourceDigest":blob.digest,"provenance":blob,
        "adjudications":[],"steering":[source],"request":blob,"protocol":"test","protocolVersion":1,
        "recoveryContract":blob,"requestContents":[],
        "accounting":{"binding":binding,"modelId":binding.model,"purpose":"main"}
    })).unwrap();
    let content = req.store(&db).unwrap();
    db.execute(
        "INSERT INTO agent_content_pins(run,content_id) VALUES(?,?)",
        params![run.to_string(), content],
    )
    .unwrap();
    let fact = index_fact(
        &db,
        run,
        &host,
        3,
        Fact::StepPrepared {
            step,
            request: req.reference().clone(),
            adjudications: vec![],
        },
    );
    queue::consume_steering(
        &db,
        &queue::Consume {
            session: session.clone(),
            requests: vec![request_id],
            expected_revision: 3,
        },
        run,
        step,
        req.reference(),
        fact,
        UnixMillis(2),
    )
    .unwrap();
    let cut = crate::session_history::capture_at(&db, owner, session, None).unwrap();
    let marker = index_checkpoint(&db, run, &host, 4, &cut);
    assert!(checkpoint(&db, run, &host, run, marker, 2, UnixMillis(3)).unwrap());
    assert!(!terminate(&db, run, &Terminal::Cancelled, 4, 4).unwrap());
    let work = claim(&db, owner);
    assert_eq!(
        (work.after, work.cut.through_sequence, work.epoch),
        (1, 3, epoch)
    );
    assert_eq!(
        read_messages(&db, &work).unwrap(),
        ["Keep diagrams editable."]
    );
}

#[test]
fn legacy_memory_conflicts_are_removed_without_losing_other_extraction_results() {
    use maka_event_log::migration;
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON").unwrap();
    let migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(crate::MIGRATIONS)
        .copied()
        .collect();
    let old: Vec<_> = migrations
        .iter()
        .copied()
        .filter(|m| m.version < 98)
        .collect();
    migration::run(&db, &old).unwrap();
    let run_owner = RunOwner {
        deployment: Uuid::new_v4(),
        namespace: InstanceId(vec![Uuid::new_v4()]),
    };
    let session_id = "checkpoint-session".to_string();
    let basis = PermissionBasis {
        boundary_revision: 0,
        binding: BindingStamp {
            id: Uuid::new_v4(),
            permission_epoch: 0,
        },
    };
    let configuration = json!({"workspace":{"id":basis.binding.id,"permissionEpochAtAttach":0,"metadataEpochAtAttach":0}, "boundary_revision":0, "backend":{"kind":"model"}});
    db.execute(
        "INSERT INTO workspace_bindings VALUES(?1,'scope','digest','{}',0,0)",
        [basis.binding.id.to_string()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO session_control(id,fingerprint,revision,created_at,updated_at,archived,configuration) VALUES(?1,'fingerprint',1,0,0,0,?2)",
        params![&session_id, configuration.to_string()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO session_creations(session_id,creation_id,fingerprint,ready) VALUES(?1,'creation','fingerprint',1)",
        [&session_id],
    )
    .unwrap();
    Set {
        owner: run_owner.clone(),
        session: session_id.clone(),
        master_epoch: 0,
        selection: Selection::Enable("project".into(), basis),
        authority: std::sync::Arc::new(()),
    }
    .execute(&db)
    .unwrap();
    let active = Uuid::new_v4();
    let pending = Uuid::new_v4();
    let owner = serde_json::to_string(&run_owner).unwrap();
    let requested = Uuid::new_v4();
    for (id, mode, state, body) in [
        (active, "auto_recall", "active", "Original preference"),
        (pending, "auto_recall", "unresolved", "Discarded suggestion"),
        (requested, "user_recall", "unresolved", "Discarded request"),
    ] {
        let id = id.to_string();
        db.execute(
            "INSERT INTO agent_memories VALUES(?1,'personal',?2,1,1,?3,?4,1,1)",
            params![owner, id, mode, state],
        )
        .unwrap();
        db.execute("INSERT INTO agent_memory_versions(namespace,scope,id,revision,body,source,digest,disposition)
            VALUES(?1,'personal',?2,1,?3,'{}',?3,'current')",params![owner,id,body]).unwrap();
        db.execute(
            "INSERT INTO agent_memory_evidence(namespace,scope,id,assertion,source,source_key)
            VALUES(?1,'personal',?2,1,'{}','source')",
            params![owner, id],
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO agent_memory_relations VALUES(?1,'personal',?2,1,?3,1,'conflict')",
        params![owner, pending.to_string(), active.to_string()],
    )
    .unwrap();
    let conflict = json!({"kind":"unresolved","id":pending,"revision":1});
    let created = json!({"kind":"created","id":active,"revision":1});
    let retired = json!({"kind":"evidence_added","id":requested,"revision":2});
    let preserved = json!({"kind":"evidence_added","id":active,"revision":2});
    for (after, results) in [
        (0, json!([conflict])),
        (1, json!([conflict, created])),
        (2, json!([retired])),
        (3, json!([conflict, preserved, retired])),
    ] {
        let result = json!({"kind":"committed","results":results});
        db.execute("INSERT INTO agent_memory_automatic_receipts(owner,session,after_sequence,through_sequence,outcome,attempts,result)
            VALUES(?1,?2,?3,?3+1,'saved',1,?4)",params![owner,session_id,after,result.to_string()]).unwrap();
    }
    migration::run(&db, &migrations).unwrap();
    let receipts = Status {
        owner: run_owner,
        session: session_id,
        master_epoch: 0,
        before_sequence: None,
    }
    .execute(&db)
    .unwrap()
    .0
    .receipts;
    assert_eq!(receipts.len(), 4);
    assert!(matches!(receipts[0].outcome, AutomaticMemoryOutcome::Saved));
    assert!(matches!(receipts[1].outcome, AutomaticMemoryOutcome::Empty));
    assert!(matches!(receipts[2].outcome, AutomaticMemoryOutcome::Saved));
    assert!(matches!(receipts[3].outcome, AutomaticMemoryOutcome::Empty));
    let skipped = json!({"kind":"skipped_conflict"});
    assert_eq!(
        json!(receipts[0].result)["results"],
        json!([skipped, preserved, skipped])
    );
    assert_eq!(json!(receipts[1].result)["results"], json!([skipped]));
    assert_eq!(
        json!(receipts[2].result)["results"],
        json!([skipped, created])
    );
    assert_eq!(json!(receipts[3].result)["results"], json!([skipped]));
    for table in [
        "agent_memories",
        "agent_memory_versions",
        "agent_memory_evidence",
        "agent_memory_matches",
        "agent_memory_recall_keys",
    ] {
        let ids: Vec<String> = db
            .prepare(&format!("SELECT id FROM {table}"))
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(ids, [active.to_string()], "{table}");
    }
    let count = |sql| db.query_row::<i64, _, _>(sql, [], |r| r.get(0)).unwrap();
    assert_eq!(count("SELECT count(*) FROM agent_memory_relations"), 0);
    assert_eq!(
        count(
            "SELECT count(*) FROM agent_memory_search WHERE agent_memory_search MATCH 'Discarded'"
        ),
        0
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM agent_memory_recall_terms WHERE agent_memory_recall_terms MATCH 'Original'"
        ),
        1
    );
}

#[test]
fn skipped_manual_conflicts_can_be_retried_after_deleting_the_original() {
    use crate::memory::{
        Scope, ScopeBinding,
        resolution::{Commit, Inspect, Judgment, Relation, SingleCommit},
    };
    use maka_agent_facts::memory::{MemoryEdit, MemoryWrite};

    let db = open_database(std::path::Path::new(":memory:"));
    let scope = Scope {
        namespace: "settings".into(),
        location: "personal".into(),
        binding: ScopeBinding::Personal,
    };
    let change = |edit, relation: Relation| {
        let writes = vec![MemoryWrite {
            edit,
            evidence: None,
        }];
        let snapshot = Inspect {
            scope: scope.clone(),
            writes: writes.clone(),
        }
        .execute(&db)
        .unwrap();
        let decisions = snapshot.deterministic(&writes).unwrap_or_else(|| {
            vec![vec![
                Judgment {
                    relation,
                    replacement_quote: None
                };
                snapshot.candidates.len()
            ]]
        });
        SingleCommit(Commit {
            scope: scope.clone(),
            source_scopes: vec![],
            writes,
            snapshot,
            decisions,
            operation: Uuid::new_v4(),
            at: 1,
        })
        .execute(&db)
        .unwrap()
        .value
    };
    let pin = |body: &str| MemoryEdit::CreateAlways {
        body: body.into(),
        metadata: Default::default(),
    };
    let original = "Use short review notes.";
    let replacement = "Use detailed review notes.";
    let MemoryResult::Saved { id, revision } = change(pin(original), Relation::Independent) else {
        panic!()
    };
    for _ in 0..2 {
        assert!(matches!(
            change(pin(replacement), Relation::Conflict),
            MemoryResult::SkippedConflict
        ));
    }
    assert_eq!(
        db.query_row("SELECT count(*) FROM agent_memories", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert!(matches!(
        change(
            MemoryEdit::Delete {
                id,
                expected_revision: revision
            },
            Relation::Independent
        ),
        MemoryResult::Deleted { .. }
    ));
    assert!(matches!(
        change(pin(replacement), Relation::Independent),
        MemoryResult::Saved { .. }
    ));
    assert!(matches!(
        change(pin(original), Relation::Independent),
        MemoryResult::Suppressed
    ));
}

#[test]
fn automatic_conflicts_advance_coverage_without_becoming_candidates() {
    use crate::memory::{
        Scope, ScopeBinding,
        resolution::{Commit, ExtractionGuard, Inspect, Judgment, Relation},
    };
    use maka_agent_facts::memory::{MemoryEdit, MemoryWrite};
    for (followup, relation, saved) in [
        (None, Relation::Independent, false),
        (
            Some("Use short review notes."),
            Relation::Independent,
            false,
        ),
        (
            Some("Prefer concise review notes."),
            Relation::Equivalent,
            false,
        ),
        (
            Some("Document reviews in notes."),
            Relation::Supplement,
            true,
        ),
        (Some("Keep full notes."), Relation::Conflict, true),
    ] {
        let db = open_database(std::path::Path::new(":memory:"));
        let (run, spec) = admit_message(&db, true);
        let cut =
            crate::session_history::capture_at(&db, &spec.owner, &spec.session_id, None).unwrap();
        let marker = index_checkpoint(&db, run, &spec, 2, &cut);
        assert!(checkpoint(&db, run, &spec, run, marker, 0, UnixMillis(5)).unwrap());
        let work = claim(&db, &spec.owner);
        let scope = Scope {
            namespace: serde_json::to_string(&spec.owner).unwrap(),
            location: work.project.clone(),
            binding: ScopeBinding::Session {
                id: spec.session_id.clone(),
                basis: work.permission_basis,
            },
        };
        let inspect = |writes: &Vec<MemoryWrite>| {
            Inspect {
                scope: scope.clone(),
                writes: writes.clone(),
            }
            .execute(&db)
            .unwrap()
        };
        let pin = vec![MemoryWrite {
            edit: MemoryEdit::CreateAlways {
                body: "Use detailed review notes.".into(),
                metadata: Default::default(),
            },
            evidence: None,
        }];
        let snapshot = inspect(&pin);
        Commit {
            scope: scope.clone(),
            source_scopes: vec![],
            decisions: snapshot.deterministic(&pin).unwrap(),
            snapshot,
            writes: pin,
            operation: Uuid::new_v4(),
            at: 1,
        }
        .execute(&db)
        .unwrap();
        let history = indexed_guard(&db, &work).unwrap();
        let sources = Page {
            guard: history.clone(),
            before: None,
            max_text_bytes: 4096,
        }
        .execute(&db)
        .unwrap()
        .sources;
        let propose = |body: &str| MemoryWrite {
            edit: MemoryEdit::Create {
                body: body.into(),
                metadata: Default::default(),
            },
            evidence: Some(
                sources[0]
                    .reference(&spec.session_id, "Use short review notes.")
                    .unwrap(),
            ),
        };
        let mut writes = vec![propose("Use short review notes.")];
        if let Some(body) = followup {
            writes.push(propose(body));
        }
        let snapshot = inspect(&writes);
        assert_eq!(snapshot.candidates.len(), 1);
        let revision = snapshot.revision;
        let comparisons = snapshot.comparisons(&writes);
        let judgments = comparisons
            .unresolved()
            .into_iter()
            .map(|(i, j)| Judgment {
                relation: match (i, j) {
                    (0, 0) => Relation::Conflict,
                    (1, 0) => Relation::Independent,
                    (1, 1) => relation.clone(),
                    _ => unreachable!(),
                },
                replacement_quote: None,
            })
            .collect();
        let extraction = ExtractionCommit {
            guard: ExtractionGuard {
                history,
                source: scope.clone(),
                destination: scope.clone(),
                destination_revision: Some(revision),
            },
            verify_project: Box::new(|| Ok(())),
            cancellation: CancellationToken::new(),
            grants: vec![ExtractionGrant::Incidental; writes.len()],
            plan: Some(Commit {
                scope: scope.clone(),
                source_scopes: vec![],
                writes: writes.clone(),
                snapshot,
                decisions: comparisons.complete(judgments).unwrap(),
                operation: work.operation,
                at: 6,
            }),
        };
        let commit = WorkCommit {
            work,
            extraction,
            authority: std::sync::Arc::new(()),
        };
        let result = commit.execute(&db).unwrap().value;
        let replay = commit.execute(&db).unwrap();
        assert!(!replay.changed);
        assert_eq!(json!(replay.value), json!(result));
        assert_eq!(
            json!(result)["results"][0],
            json!({"kind":"skipped_conflict"})
        );
        if followup.is_some() {
            assert_eq!(
                json!(result)["results"][1]["kind"],
                if saved { "created" } else { "skipped_conflict" }
            );
        }
        let after = inspect(&writes);
        assert_eq!(after.revision, revision + u64::from(saved));
        assert_eq!(after.candidates.len(), 1 + usize::from(saved));
        assert!(
            after
                .candidates
                .iter()
                .all(|r| r.body != "Use short review notes.")
        );
        assert!(
            after
                .candidates
                .iter()
                .any(|r| r.body == "Use detailed review notes.")
        );
        let status = Status {
            owner: spec.owner,
            session: spec.session_id,
            master_epoch: 0,
            before_sequence: None,
        }
        .execute(&db)
        .unwrap()
        .0;
        assert_eq!(status.settled_through, cut.through_sequence);
        assert_eq!(status.receipts.len(), 1);
        assert!(matches!(
            (saved, &status.receipts[0].outcome),
            (true, AutomaticMemoryOutcome::Saved) | (false, AutomaticMemoryOutcome::Empty)
        ));
    }
}
