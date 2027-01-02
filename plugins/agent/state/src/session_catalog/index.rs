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
use crate::fold::RunView;
use maka_agent_facts::{
    artifact::content_digest,
    model::{ModelPart, TextKind},
};
use maka_plugin_core::operation::{OperationCleanup, OperationOutcome, Receipt};
use rusqlite::{OptionalExtension, params};

pub(crate) fn sets_message_backend(spec: &RunSpec) -> bool {
    matches!(spec.origin, maka_agent_facts::durable::RunOrigin::Local)
        && matches!(
            spec.trigger,
            Trigger::Message { .. } | Trigger::CheckpointHandoff { .. }
        )
}

fn index_admission(
    c: &Connection,
    spec: &RunSpec,
    run: &str,
    owner: &str,
    admission: i64,
) -> Result<(), StoreError> {
    c.prepare_cached("INSERT INTO agent_catalog_runs(run,owner,session,admission_sequence,message_backend) VALUES(?,?,?,?,?) ON CONFLICT(run) DO NOTHING")?
        .execute(params![run, owner, spec.session_id, admission, sets_message_backend(spec)])?;
    Ok(())
}

pub(crate) fn index_batch(
    c: &Connection,
    spec: &RunSpec,
    owner: &str,
    admission_sequence: u64,
    items: &[(&RecordedFact, u64)],
) -> Result<(), StoreError> {
    if items.is_empty() || matches!(spec.backend, BackendSpec::Realtime { .. }) {
        return Ok(());
    }
    if spec.schema_version != SCHEMA_VERSION {
        return Err(invalid("unsupported or invalid catalog fact"));
    }
    let admission = sqlite_integer(admission_sequence)?;
    if admission <= 0 {
        return Err(invalid("invalid catalog Run admission sequence"));
    }
    let historical = matches!(spec.backend, BackendSpec::Historical {});
    let mut max_seq: i64 = 0;
    let mut terminal_seq: i64 = 0;
    let mut late_seq: i64 = 0;
    for (fact, sequence) in items {
        if fact.schema_version != SCHEMA_VERSION || fact.at.0 < 0 {
            return Err(invalid("unsupported or invalid catalog fact"));
        }
        let seq = sqlite_integer(*sequence)?;
        if seq == 0 {
            return Err(invalid("invalid zero catalog fact sequence"));
        }
        max_seq = max_seq.max(seq);
        if !historical && matches!(fact.fact, Fact::RunTerminated { .. }) {
            terminal_seq = terminal_seq.max(seq);
        } else if !historical && fact.fact.is_late() {
            late_seq = late_seq.max(seq);
        }
    }
    let run_str = items[0].0.run.to_string();
    c.prepare_cached("INSERT INTO agent_catalog_sessions(owner,session,last_sequence,terminal_sequence) VALUES(?,?,?,?) ON CONFLICT(owner,session) DO UPDATE SET last_sequence=max(last_sequence,excluded.last_sequence),terminal_sequence=max(terminal_sequence,excluded.terminal_sequence)")?
        .execute(params![owner, spec.session_id, max_seq, terminal_seq])?;
    index_admission(c, spec, &run_str, owner, admission)?;
    if terminal_seq > 0 {
        c.prepare_cached("UPDATE agent_catalog_runs SET terminal_sequence=? WHERE run=?")?
            .execute(params![terminal_seq, run_str])?;
    }
    if late_seq > 0 {
        c.prepare_cached("UPDATE agent_catalog_runs SET late_sequence=max(late_sequence,?) WHERE run=? AND terminal_sequence>0 AND terminal_sequence<?")?
            .execute(params![late_seq, run_str, late_seq])?;
    }
    let mut refresh_sort = false;
    for (fact, sequence) in items {
        if let Some((message, preview)) = fact_message(spec, fact) {
            c.prepare_cached("INSERT INTO agent_catalog_messages(owner,session,sequence,message,at,preview) VALUES(?,?,?,?,?,?) ON CONFLICT(owner,session,sequence) DO NOTHING")?
                .execute(params![
                    owner,
                    spec.session_id,
                    sqlite_integer(*sequence)?,
                    message,
                    fact.at.0,
                    preview
                ])?;
        }
        if matches!(fact.fact, Fact::RunAdmitted { .. })
            && (historical || matches!(spec.trigger, Trigger::Message { .. }))
        {
            refresh_sort = true;
        }
    }
    if refresh_sort {
        refresh_activity_at(c, owner, &spec.session_id)?;
    }
    Ok(())
}

pub(crate) fn index_fact(
    c: &Connection,
    spec: &RunSpec,
    fact: &RecordedFact,
    sequence: u64,
) -> Result<(), StoreError> {
    if matches!(spec.backend, BackendSpec::Realtime { .. }) {
        return Ok(());
    }
    if fact.schema_version != SCHEMA_VERSION
        || spec.schema_version != SCHEMA_VERSION
        || fact.at.0 < 0
    {
        return Err(invalid("unsupported or invalid catalog fact"));
    }
    let sequence = sqlite_integer(sequence)?;
    if sequence == 0 {
        return Err(invalid("invalid zero catalog fact sequence"));
    }
    let historical = matches!(spec.backend, BackendSpec::Historical {});
    let owner = serde_json::to_string(&spec.owner)?;
    c.prepare_cached("INSERT INTO agent_catalog_sessions(owner,session,last_sequence,terminal_sequence) VALUES(?,?,?,?) ON CONFLICT(owner,session) DO UPDATE SET last_sequence=max(last_sequence,excluded.last_sequence),terminal_sequence=max(terminal_sequence,excluded.terminal_sequence)")?
        .execute(params![owner, spec.session_id, sequence, if !historical && matches!(fact.fact, Fact::RunTerminated { .. }) { sequence } else { 0 }])?;
    let admission: i64 = c
        .prepare_cached("SELECT sequence FROM agent_facts WHERE run=? AND revision=1")?
        .query_row([fact.run.to_string()], |r| r.get(0))?;
    if admission <= 0 {
        return Err(invalid("invalid catalog Run admission sequence"));
    }
    index_admission(c, spec, &fact.run.to_string(), &owner, admission)?;
    if !historical && matches!(fact.fact, Fact::RunTerminated { .. }) {
        c.prepare_cached("UPDATE agent_catalog_runs SET terminal_sequence=? WHERE run=?")?
            .execute(params![sequence, fact.run.to_string()])?;
    } else if !historical && fact.fact.is_late() {
        c.prepare_cached("UPDATE agent_catalog_runs SET late_sequence=max(late_sequence,?) WHERE run=? AND terminal_sequence>0 AND terminal_sequence<?")?
            .execute(params![sequence, fact.run.to_string(), sequence])?;
    }
    let message = fact_message(spec, fact);
    if let Some((message, preview)) = message {
        c.prepare_cached("INSERT INTO agent_catalog_messages(owner,session,sequence,message,at,preview) VALUES(?,?,?,?,?,?) ON CONFLICT(owner,session,sequence) DO NOTHING")?
            .execute(params![owner, spec.session_id, sequence, message, fact.at.0, preview])?;
    }
    if matches!(fact.fact, Fact::RunAdmitted { .. })
        && (historical || matches!(spec.trigger, Trigger::Message { .. }))
    {
        refresh_activity_at(c, &owner, &spec.session_id)?;
    }
    Ok(())
}

pub(crate) fn refresh_activity_at(
    c: &Connection,
    owner: &str,
    session: &str,
) -> Result<(), StoreError> {
    let activity_at: i64 = c
        .prepare_cached(
            "SELECT max(
                COALESCE((
                    SELECT m.at
                    FROM agent_catalog_runs admitted
                    JOIN agent_catalog_messages m
                      ON m.owner = admitted.owner
                     AND m.session = admitted.session
                     AND m.sequence = admitted.admission_sequence
                    WHERE admitted.owner = ?1
                      AND admitted.session = ?2
                      AND admitted.admission_sequence > COALESCE((
                          SELECT MAX(marker.sequence)
                          FROM agent_namespaces ns
                          JOIN agent_session_history marker INDEXED BY agent_session_history_historical
                            ON marker.namespace_id = ns.id AND marker.historical = 1
                          WHERE ns.owner = ?1 AND ns.session = ?2
                      ), 0)
                    ORDER BY admitted.admission_sequence DESC
                    LIMIT 1
                ), 0),
                COALESCE((
                    SELECT m.at
                    FROM agent_room_messages m
                    WHERE m.owner = ?1
                      AND m.session = ?2
                      AND EXISTS(SELECT 1 FROM agent_rooms r WHERE r.owner = ?1 AND r.session = ?2)
                    ORDER BY m.sequence DESC
                    LIMIT 1
                ), 0),
                COALESCE((
                    SELECT CAST(json_extract(sc.summary_json, '$.summary.updatedAt') AS INTEGER)
                    FROM agent_namespaces ns
                    JOIN agent_session_history src
                      ON src.namespace_id = ns.id
                     AND src.sequence = (
                         SELECT MAX(marker.sequence)
                         FROM agent_session_history marker INDEXED BY agent_session_history_historical
                         WHERE marker.namespace_id = ns.id AND marker.historical = 1
                     )
                    JOIN agent_history_snapshot_adoptions sa ON sa.run = src.run
                    JOIN agent_history_snapshot_catalog sc ON sc.snapshot = sa.snapshot
                    WHERE ns.owner = ?1 AND ns.session = ?2
                ), 0)
            )",
        )?
        .query_row(params![owner, session], |r| r.get(0))?;
    if activity_at > 0 {
        c.prepare_cached(
            "INSERT INTO agent_catalog_sessions(owner,session,last_sequence,terminal_sequence,activity_at)
             VALUES(?1,?2,0,0,?3)
             ON CONFLICT(owner,session) DO UPDATE SET activity_at=excluded.activity_at",
        )?
        .execute(params![owner, session, activity_at])?;
    } else {
        c.prepare_cached(
            "UPDATE agent_catalog_sessions SET activity_at=0 WHERE owner=?1 AND session=?2",
        )?
        .execute(params![owner, session])?;
    }
    Ok(())
}

pub(crate) fn refresh_snapshot_activity(c: &Connection, snapshot: &str) -> Result<(), StoreError> {
    let targets: Vec<(String, String)> = c
        .prepare_cached(
            "SELECT DISTINCT r.owner, r.session
             FROM agent_history_snapshot_adoptions a
             JOIN agent_run_specs r ON r.run = a.run
             WHERE a.snapshot = ?1",
        )?
        .query_map([snapshot], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    for (owner, session) in targets {
        refresh_activity_at(c, &owner, &session)?;
    }
    Ok(())
}

pub(crate) fn fact_message(
    spec: &RunSpec,
    fact: &RecordedFact,
) -> Option<(String, Option<String>)> {
    if matches!(spec.backend, BackendSpec::Historical {}) {
        return None;
    }
    match &fact.fact {
        Fact::RunAdmitted { .. } => match &spec.trigger {
            Trigger::Message { message_id } => Some((message_id.clone(), None)),
            _ => None,
        },
        Fact::ModelObserved {
            part:
                ModelPart::Text {
                    text_kind: TextKind::Text,
                    text,
                    ..
                },
            ..
        } if !text.is_empty() => Some((
            fact.id.to_string(),
            Some(
                text.chunks()
                    .flat_map(str::chars)
                    .take(160)
                    .collect::<String>(),
            ),
        )),
        Fact::ExternalTaskObserved {
            task,
            output: maka_agent_facts::executor::Output::OutputDelta { message_id, text },
            ..
        } if !text.is_empty() => Some((
            maka_agent_facts::executor::message_id(fact.run, *task, message_id),
            Some(text.chars().take(160).collect()),
        )),
        _ => None,
    }
}

fn run_flags(view: &RunView) -> (bool, bool, bool) {
    let blocked = view
        .blockers
        .values()
        .any(|b| b.decision.is_none() && b.resolved_by.is_none());
    let unknown = has_unknown_effects(view, false);
    let cleanup = view.tools.values().any(|t| {
        t.original.is_some()
            && !matches!(
                &t.receipt,
                Some(Receipt::Recorded {
                    cleanup: OperationCleanup::Confirmed,
                    ..
                })
            )
    });
    (blocked, unknown, cleanup)
}

pub(crate) fn has_unknown_effects(view: &RunView, allow_closed_native_unobservable: bool) -> bool {
    view.tools.values().any(|t| {
        !t.outcome_unknown_accepted()
            && matches!(
                &t.receipt,
                Some(
                    Receipt::Recorded {
                        outcome: OperationOutcome::Unknown { .. },
                        ..
                    } | Receipt::Unavailable { .. }
                )
            )
    }) || view.blockers.values().any(|b| {
        b.resolved_by.is_none()
            && b.decision.is_none()
            && match b.reason {
                BlockerKind::OperationUnknown { .. }
                | BlockerKind::ProviderEffectUnknown { .. }
                | BlockerKind::OriginalAdmissionUnknown { .. } => true,
                BlockerKind::ExternalTaskUnobservable { .. } => {
                    !(allow_closed_native_unobservable && view.closed_native_process())
                }
                _ => false,
            }
    })
}

pub(crate) fn run_status(view: &RunView, late_sequence: u64) -> RunStatus {
    let (blocked, unknown_effects, cleanup_pending) = run_flags(view);
    RunStatus {
        run: view.run,
        terminal: view.terminal.clone(),
        stopped: view.stopped,
        blocked,
        unknown_effects,
        cleanup_pending,
        late_sequence,
    }
}

pub(crate) fn index_run(c: &Connection, view: &RunView) -> Result<(), StoreError> {
    if matches!(view.spec.backend, BackendSpec::Realtime { .. }) {
        return Ok(());
    }
    let (blocked, unknown, cleanup) = run_flags(view);
    let changed = c
        .prepare_cached("UPDATE agent_catalog_runs SET live=?,terminal=?,stopped=?,blocked=?,unknown_effects=?,cleanup_pending=? WHERE run=?")?
        .execute(params![
            view.terminal.is_none(),
            view.terminal.as_ref().map(serde_json::to_string).transpose()?,
            view.stopped,
            blocked,
            unknown,
            cleanup,
            view.run.to_string()
        ])?;
    if changed != 1 {
        return Err(invalid(
            "catalog Run fact index is absent; rebuild required",
        ));
    }
    Ok(())
}

fn fold_event(
    c: &Connection,
    owner: &str,
    session: &str,
    revision: u64,
    event: &Event,
) -> Result<(), StoreError> {
    c.execute("INSERT INTO agent_catalog_controls(owner,session,revision) VALUES(?,?,0) ON CONFLICT DO NOTHING",params![owner,session])?;
    match event {
        Event::ReadThrough {
            message_id,
            through_sequence,
        } => {
            c.execute("UPDATE agent_catalog_controls SET revision=?,read_through=max(read_through,?),read_message=? WHERE owner=? AND session=?",params![sqlite_integer(revision)?,sqlite_integer(*through_sequence)?,message_id,owner,session])?;
        }
        Event::LineageEstablished { lineage, .. } => {
            c.execute("UPDATE agent_catalog_controls SET revision=?,lineage=? WHERE owner=? AND session=?",params![sqlite_integer(revision)?,serde_json::to_string(lineage)?,owner,session])?;
        }
    }
    Ok(())
}

fn check_source(
    c: &Connection,
    catalog: &SessionCatalog,
    session: &str,
    lineage: &Lineage,
    source: &HistoryCut,
) -> Result<(), StoreError> {
    catalog.check_session(&source.session)?;
    if source.owner != catalog.owner || source.session == session {
        return Err(invalid("foreign lineage source"));
    }
    let parent = match lineage {
        Lineage::Branch { origin } => &origin.parent_session_id,
        Lineage::Revision {
            parent_session_id, ..
        } => parent_session_id,
    };
    if parent != &source.session {
        return Err(invalid("lineage parent differs from exact source cut"));
    }
    let digest = if source.through_sequence == 0 {
        content_digest(&serde_json::to_vec(&(
            "maka.session-history.v1",
            &source.owner,
            &source.session,
        ))?)
    } else {
        let Some(ns_id) = crate::namespace::find_id(c, &catalog.owner_key()?, &source.session)?
        else {
            return Err(invalid("lineage canonical source cut unavailable"));
        };
        c.query_row(
            "SELECT prefix_digest FROM agent_session_history WHERE namespace_id=? AND sequence=?",
            params![ns_id, sqlite_integer(source.through_sequence)?],
            |r| crate::session_history::read_prefix_digest(r, 0),
        )
        .optional()?
        .ok_or_else(|| invalid("lineage canonical source cut unavailable"))?
    };
    if digest != source.digest {
        return Err(StoreError::EventConflict);
    }
    Ok(())
}

pub(super) fn control(
    c: &Connection,
    catalog: &SessionCatalog,
    session: &str,
    command: ControlCommand,
) -> Result<(u64, bool), StoreError> {
    catalog.check_session(session)?;
    sqlite_integer(command.expected_revision)?;
    if command.at.0 < 0 {
        return Err(invalid("invalid catalog decision timestamp"));
    }
    let owner = catalog.owner_key()?;
    let encoded = serde_json::to_string(&command)?;
    let previous:Option<(u32,i64,String)> = c.query_row("SELECT schema_version,revision,command_json FROM agent_catalog_events WHERE owner=? AND session=? AND id=?",params![owner,session,command.id.to_string()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
    if let Some((version, revision, original)) = previous {
        if version != CATALOG_SCHEMA_VERSION {
            return Err(invalid("unsupported catalog decision schema"));
        }
        if original != encoded {
            return Err(StoreError::EventConflict);
        }
        return Ok((unsigned_integer(revision)?, false));
    }
    let visible:bool = c.query_row("SELECT EXISTS(SELECT 1 FROM session_control s JOIN session_creations r ON r.session_id=s.id WHERE s.id=? AND r.ready=1 AND r.visible=1 AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1))",[session],|r|r.get(0))?;
    if !visible {
        return Err(StoreError::SessionNotFound);
    }
    let current: Option<(i64, Option<String>)> = c
        .query_row(
            "SELECT revision,lineage FROM agent_catalog_controls WHERE owner=? AND session=?",
            params![owner, session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (revision, lineage) = current.unwrap_or((0, None));
    let revision = unsigned_integer(revision)?;
    let canonical_revision: i64 = c.query_row(
        "SELECT COALESCE(MAX(revision),0) FROM agent_catalog_events WHERE owner=? AND session=?",
        params![owner, session],
        |r| r.get(0),
    )?;
    if unsigned_integer(canonical_revision)? != revision {
        return Err(invalid(
            "catalog decision index absent; explicit rebuild required",
        ));
    }
    if command.expected_revision != revision {
        return Err(StoreError::RevisionConflict {
            expected: command.expected_revision.to_string(),
            actual: revision.to_string(),
        });
    }
    let ControlEdit::EstablishLineage {
        lineage: requested,
        source,
    } = &command.edit;
    check_source(c, catalog, session, requested, source)?;
    if lineage.is_some() {
        return Err(StoreError::EventConflict);
    }
    let event = Event::LineageEstablished {
        lineage: requested.clone(),
        source: source.clone(),
    };
    let next = revision
        .checked_add(1)
        .filter(|r| *r <= 9_007_199_254_740_991)
        .ok_or_else(|| invalid("catalog decision revision exhausted"))?;
    c.execute("INSERT INTO agent_catalog_events(owner,session,revision,id,at,schema_version,command_json,event_json) VALUES(?,?,?,?,?,?,?,?)",params![owner,session,sqlite_integer(next)?,command.id.to_string(),command.at.0,CATALOG_SCHEMA_VERSION,encoded,serde_json::to_string(&event)?])?;
    fold_event(c, &owner, session, next, &event)?;
    Ok((next, true))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MarkReadCommand<'a> {
    id: FactId,
    at: UnixMillis,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_message_id: Option<&'a str>,
}

pub(super) fn mark_read(
    c: &Connection,
    catalog: &SessionCatalog,
    session: &str,
    id: FactId,
    at: UnixMillis,
    expected_message_id: Option<&str>,
) -> Result<Option<(Record, bool)>, StoreError> {
    catalog.check_session(session)?;
    if at.0 < 0 {
        return Err(invalid("invalid catalog decision timestamp"));
    }
    let owner = catalog.owner_key()?;
    let command = MarkReadCommand {
        id,
        at,
        expected_message_id,
    };
    let previous: Option<(u32, String)> = c
        .query_row(
            "SELECT schema_version,command_json FROM agent_catalog_events WHERE owner=? AND session=? AND id=?",
            params![owner, session, id.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((version, original)) = previous {
        if version != CATALOG_SCHEMA_VERSION {
            return Err(invalid("unsupported catalog decision schema"));
        }
        if original != serde_json::to_string(&command)? {
            return Err(StoreError::EventConflict);
        }
        return Ok(catalog
            .record_in_tx(c, session)?
            .map(|record| (record, false)));
    }
    let Some(record) = catalog.record_in_tx(c, session)? else {
        return Ok(None);
    };
    let tail = record
        .last_message
        .as_ref()
        .map(|message| message.tail_message_id.as_str());
    let resolved_message_id = match expected_message_id {
        Some(expected) => {
            if tail != Some(expected)
                || (!record.read_state.has_unread
                    && !record.status.late_evidence
                    && record.read_state.last_read_message_id.as_deref() == Some(expected))
            {
                return Ok(Some((record, false)));
            }
            expected.to_owned()
        }
        None => {
            let Some(tail) = tail else {
                return Ok(Some((record, false)));
            };
            if !record.read_state.has_unread && !record.status.late_evidence {
                return Ok(Some((record, false)));
            }
            tail.to_owned()
        }
    };
    append_read_through(c, &owner, session, command, Some(resolved_message_id))?;
    refresh_room_unread_count(c, &owner, session)?;
    let updated = catalog
        .record_in_tx(c, session)?
        .ok_or(StoreError::SessionNotFound)?;
    Ok(Some((updated, true)))
}

pub fn mark_archived_worker_read_in_tx(c: &Connection, session: &str) -> Result<(), StoreError> {
    let owner: Option<String> = c
        .prepare_cached(
            "SELECT owner FROM agent_runs r WHERE session=?1
         AND EXISTS(SELECT 1 FROM agent_catalog_sessions a WHERE a.owner=r.owner AND a.session=r.session)
         ORDER BY admission_sequence DESC LIMIT 1",
        )?
        .query_row([session], |r| r.get(0))
        .optional()?;
    if let Some(owner) = owner {
        mark_worker_read_in_tx(c, session, owner)?;
    }
    Ok(())
}

pub fn mark_worker_run_read_in_tx(
    c: &Connection,
    session: &str,
    expected: RunId,
) -> Result<bool, StoreError> {
    let latest: Option<(String, String, Option<String>)> = c
        .prepare_cached(
            "SELECT owner, run, terminal FROM agent_runs
             WHERE session=?1 AND realtime=0 ORDER BY admission_sequence DESC LIMIT 1",
        )?
        .query_row([session], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .optional()?;
    let Some((owner, run, terminal)) = latest else {
        return Ok(false);
    };
    if run != expected.to_string()
        || terminal.is_none()
        || terminal.as_deref() == Some(r#""failed""#)
    {
        return Ok(false);
    }
    mark_worker_read_in_tx(c, session, owner)
}

fn mark_worker_read_in_tx(
    c: &Connection,
    session: &str,
    owner: String,
) -> Result<bool, StoreError> {
    let tail: Option<Option<String>> = c
        .prepare_cached(
            "SELECT (SELECT message FROM agent_catalog_messages m
                     WHERE m.owner=a.owner AND m.session=a.session ORDER BY sequence DESC LIMIT 1)
             FROM agent_catalog_sessions a
             LEFT JOIN agent_catalog_controls k ON k.owner=a.owner AND k.session=a.session
             WHERE a.owner=?1 AND a.session=?2
               AND (a.terminal_sequence>COALESCE(k.read_through,0) OR EXISTS (
                   SELECT 1 FROM agent_catalog_runs r WHERE r.owner=a.owner AND r.session=a.session
                     AND r.late_sequence>COALESCE(k.read_through,0)
               ))",
        )?
        .query_row(params![&owner, session], |row| row.get(0))
        .optional()?;
    let Some(message) = tail else {
        return Ok(false);
    };
    let command = MarkReadCommand {
        id: FactId::new(),
        at: crate::sql::now()?,
        expected_message_id: None,
    };
    append_read_through(c, &owner, session, command, message)?;
    Ok(true)
}

// Migration 118 runs this before `agent_catalog_sessions.unread_count` exists (migration 126).
fn append_read_through(
    c: &Connection,
    owner: &str,
    session: &str,
    command: MarkReadCommand<'_>,
    resolved_message_id: Option<String>,
) -> Result<(), StoreError> {
    let revision: i64 = c
        .query_row(
            "SELECT revision FROM agent_catalog_controls WHERE owner=? AND session=?",
            params![owner, session],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0);
    let revision = unsigned_integer(revision)?;
    let canonical_revision: i64 = c.query_row(
        "SELECT COALESCE(MAX(revision),0) FROM agent_catalog_events WHERE owner=? AND session=?",
        params![owner, session],
        |r| r.get(0),
    )?;
    if unsigned_integer(canonical_revision)? != revision {
        return Err(invalid(
            "catalog decision index absent; explicit rebuild required",
        ));
    }
    let through_sequence: i64 = c.query_row(
        "SELECT last_sequence FROM agent_catalog_sessions WHERE owner=? AND session=?",
        params![owner, session],
        |r| r.get(0),
    )?;
    let event = Event::ReadThrough {
        message_id: resolved_message_id,
        through_sequence: unsigned_integer(through_sequence)?,
    };
    let next = revision
        .checked_add(1)
        .filter(|r| *r <= 9_007_199_254_740_991)
        .ok_or_else(|| invalid("catalog decision revision exhausted"))?;
    c.execute(
        "INSERT INTO agent_catalog_events(owner,session,revision,id,at,schema_version,command_json,event_json) VALUES(?,?,?,?,?,?,?,?)",
        params![
            owner,
            session,
            sqlite_integer(next)?,
            command.id.to_string(),
            command.at.0,
            CATALOG_SCHEMA_VERSION,
            serde_json::to_string(&command)?,
            serde_json::to_string(&event)?
        ],
    )?;
    fold_event(c, owner, session, next, &event)
}

pub(super) fn refresh_room_unread_count(
    c: &Connection,
    owner: &str,
    session: &str,
) -> Result<(), StoreError> {
    c.execute(
        "UPDATE agent_catalog_sessions
         SET unread_count = (
             SELECT COUNT(*) FROM agent_room_messages m
             WHERE m.owner=?1 AND m.session=?2
               AND m.sequence > COALESCE((SELECT read_through FROM agent_catalog_controls WHERE owner=?1 AND session=?2),0)
               AND m.deleted_at IS NULL
               AND COALESCE(json_extract(m.body_json,'$.author.kind'),'')<>'human'
         )
         WHERE owner=?1 AND session=?2
           AND EXISTS(SELECT 1 FROM agent_rooms room WHERE room.owner=?1 AND room.session=?2)",
        params![owner, session],
    )?;
    Ok(())
}

pub(super) fn rebuild(
    c: &Connection,
    catalog: &SessionCatalog,
    session: &str,
) -> Result<(), StoreError> {
    catalog.check_session(session)?;
    let owner = catalog.owner_key()?;
    for table in [
        "agent_catalog_controls",
        "agent_catalog_sessions",
        "agent_catalog_messages",
        "agent_catalog_runs",
    ] {
        c.execute(
            &format!("DELETE FROM {table} WHERE owner=? AND session=?"),
            params![owner, session],
        )?;
    }
    // Explicit repair reads canonical facts in bounded pages, never the former
    // Root runtime_events or a disposable Run/catalog projection.
    let mut run_cursor = String::new();
    loop {
        let runs:Vec<(String,u32,Vec<u8>)> = c.prepare_cached("SELECT r.run,r.schema_version,maka_content_bytes(b.payload,b.encoding) FROM agent_run_specs r JOIN contents b ON b.id=r.spec_content_id WHERE r.owner=? AND r.session=? AND r.run>? ORDER BY r.run LIMIT 32")?.query_map(params![owner,session,run_cursor],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?.collect::<Result<_,_>>()?;
        if runs.is_empty() {
            break;
        }
        for (run, version, bytes) in runs {
            if version != SCHEMA_VERSION {
                return Err(invalid("unsupported catalog Run schema"));
            }
            let spec: RunSpec = serde_json::from_slice(&bytes)?;
            let run_id: RunId = serde_json::from_value(serde_json::Value::String(run.clone()))?;
            if spec.owner != catalog.owner
                || spec.session_id != session
                || spec.schema_version != SCHEMA_VERSION
            {
                return Err(StoreError::EventConflict);
            }
            let mut view = RunView::admitted(run_id, spec.clone())?;
            let mut sequence = 0;
            loop {
                let facts:Vec<(i64,u32,Vec<u8>)> = c.prepare_cached("SELECT f.sequence,f.schema_version,maka_content_bytes(b.payload,b.encoding) FROM agent_facts f JOIN contents b ON b.id=f.body_content_id WHERE f.run=? AND f.sequence>? ORDER BY f.sequence LIMIT 128")?.query_map(params![run,sequence],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?.collect::<Result<_,_>>()?;
                if facts.is_empty() {
                    break;
                }
                for (seq, version, bytes) in facts {
                    if version != SCHEMA_VERSION {
                        return Err(invalid("unsupported catalog fact schema"));
                    }
                    let fact: RecordedFact = serde_json::from_slice(&bytes)?;
                    if fact.run != run_id {
                        return Err(StoreError::EventConflict);
                    }
                    view.apply(&fact)?;
                    index_fact(c, &spec, &fact, unsigned_integer(seq)?)?;
                    sequence = seq;
                }
            }
            index_run(c, &view)?;
            run_cursor = run;
        }
    }
    c.execute(
        "INSERT INTO agent_catalog_sessions(owner,session,last_sequence) SELECT owner,session,MAX(sequence) FROM agent_room_messages WHERE owner=? AND session=? GROUP BY owner,session ON CONFLICT(owner,session) DO UPDATE SET last_sequence=max(last_sequence,excluded.last_sequence)",
        params![owner, session],
    )?;
    refresh_activity_at(c, &owner, session)?;
    let mut revision = 0;
    loop {
        let events:Vec<(i64,u32,String)> = c.prepare_cached("SELECT revision,schema_version,event_json FROM agent_catalog_events WHERE owner=? AND session=? AND revision>? ORDER BY revision LIMIT 128")?.query_map(params![owner,session,revision],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?.collect::<Result<_,_>>()?;
        if events.is_empty() {
            break;
        }
        for (rev, version, json) in events {
            if version != CATALOG_SCHEMA_VERSION || rev != revision + 1 {
                return Err(invalid("unsupported or discontinuous catalog journal"));
            }
            fold_event(
                c,
                &owner,
                session,
                unsigned_integer(rev)?,
                &serde_json::from_str(&json)?,
            )?;
            revision = rev;
        }
    }
    refresh_room_unread_count(c, &owner, session)?;
    c.execute(
        "UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1",
        [],
    )?;
    Ok(())
}
