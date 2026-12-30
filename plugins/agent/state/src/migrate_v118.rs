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

use crate::{session_catalog::mark_archived_worker_read_in_tx, store::quiescence::observe};
use maka_agent_facts::{artifact::content_digest, durable::RunOwner};
use maka_event_log::{StoreError, sessions::bump_rooms_containing_member};
use maka_plugin_core::operation::OperationResult;
use rusqlite::{Connection, OptionalExtension};
use serde_json::json;
use std::collections::HashSet;

pub(super) fn migrate(c: &Connection) -> Result<(), StoreError> {
    archive_branches(c)?;
    c.execute_batch("DROP TABLE retired_baka_workers")?;
    Ok(())
}

fn archive_branches(c: &Connection) -> Result<(), StoreError> {
    let detached = detached_workers(c)?;
    let mut roots = c.prepare(
        "SELECT worker,owner FROM retired_baka_workers
         GROUP BY worker HAVING max(protected)=0",
    )?;
    let mut branch = c.prepare("SELECT session FROM retired_baka_workers WHERE worker=?1")?;
    let mut archive = c.prepare(
        "UPDATE session_control SET archived=1,revision=revision+1 WHERE id=?1 AND archived=0",
    )?;
    let mut rows = roots.query([])?;
    let mut changed = false;
    'worker: while let Some(row) = rows.next()? {
        let worker: String = row.get(0)?;
        let owner: RunOwner = serde_json::from_str(&row.get::<_, String>(1)?)?;
        let mut sessions = Vec::new();
        for session in branch.query_map([&worker], |r| r.get::<_, String>(0))? {
            let session = session?;
            if detached.contains(&session) || !observe(c, &owner, &session)?.is_quiescent() {
                continue 'worker;
            }
            sessions.push(session);
        }
        for session in sessions {
            if archive.execute([&session])? == 1 {
                mark_archived_worker_read_in_tx(c, &session)?;
                bump_rooms_containing_member(c, &session)?;
                changed = true;
            }
        }
    }
    if changed {
        c.execute_batch(
            "UPDATE session_catalog_revision SET revision=revision+1 WHERE singleton=1;
             UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;",
        )?;
    }
    Ok(())
}

fn detached_workers(c: &Connection) -> Result<HashSet<String>, StoreError> {
    let mut detached = HashSet::new();
    let mut owners =
        c.prepare("SELECT DISTINCT owner FROM retired_baka_workers WHERE protected=0")?;
    for owner in owners.query_map([], |row| row.get::<_, String>(0))? {
        let owner_key = owner?;
        let owner: RunOwner = serde_json::from_str(&owner_key)?;
        let domain: Option<String> = c
            .query_row(
                "SELECT maka_content_text(request_json,request_encoding) ->> '$.source.stateDomain'
             FROM application_operations WHERE deployment=?1 AND namespace=?2 LIMIT 1",
                [
                    owner.deployment.to_string(),
                    serde_json::to_string(&owner.namespace)?,
                ],
                |r| r.get(0),
            )
            .optional()?;
        let Some(domain) = domain else { continue };
        let mut receipt = c.prepare(
            "SELECT 1 FROM contents b CROSS JOIN application_operations o INDEXED BY operation_content_refs
             ON o.outcome_content_id=b.id WHERE b.content_sha256=?1
               AND maka_content_text(o.request_json,o.request_encoding) ->> '$.method'='changeBakaWorkItem'
               AND maka_content_text(o.request_json,o.request_encoding) ->> '$.input.kind' IN ('detach','detach_item')"
        )?;
        let mut was_detached = |id: &str| -> Result<bool, StoreError> {
            let result = OperationResult::Success {
                value: json!({"id":id}),
            };
            Ok(receipt.exists([content_digest(&serde_json::to_vec(&result)?)])?)
        };
        let mut ids =
            c.prepare("SELECT session FROM retired_baka_workers WHERE owner=?1 AND protected=0")?;
        for id in ids.query_map([&owner_key], |r| r.get::<_, String>(0))? {
            let id = id?;
            if was_detached(&format!("maka://root/{domain}/session/{id}"))? {
                detached.insert(id);
            }
        }
        let mut groups = c.prepare(
            "SELECT substr(key,instr(key,'work_item/')+length('work_item/')) FROM plugin_data
             WHERE package_id='maka.baka' AND scope_id='profile' AND value_json IS NULL
               AND (key GLOB 'work_item/work_*' OR key GLOB 'ma_*_work_item/work_*')",
        )?;
        let mut groups = groups.query([])?;
        while let Some(row) = groups.next()? {
            if was_detached(&row.get::<_, String>(0)?)? {
                read_detached_members(c, &owner_key, &mut detached)?;
                break;
            }
        }
    }
    Ok(detached)
}

fn read_detached_members(
    c: &Connection,
    owner: &str,
    detached: &mut HashSet<String>,
) -> Result<(), StoreError> {
    let mut deltas = c.prepare(
        "SELECT maka_content_text(delta.payload,delta.encoding) ->> '$.content.text'
         FROM agent_runs r INDEXED BY agent_runs_session
         CROSS JOIN agent_facts f ON f.sequence=r.admission_sequence
         CROSS JOIN agent_run_specs s ON s.run=r.run
         CROSS JOIN contents spec ON spec.id=s.spec_content_id
         CROSS JOIN contents delta ON delta.content_sha256=
             maka_content_text(spec.payload,spec.encoding) ->> '$.workFactsDelta.digest'
         WHERE r.owner=?1 AND r.local=1 AND r.session IN (
             SELECT value_json ->> 'sessionId' FROM plugin_data
             WHERE package_id='maka.baka' AND scope_id='profile' AND value_json IS NOT NULL
               AND (key='baka' OR key GLOB 'ma_*_baka')
         )
           AND f.at >= (SELECT unixepoch(installed_on)*1000 FROM _sqlx_migrations WHERE version=115)"
    )?;
    for row in deltas.query_map([owner], |r| r.get::<_, String>(0))? {
        let text = row?;
        if let Some(data) = text
            .strip_prefix("<work_facts_delta>\n")
            .and_then(|s| s.lines().next())
        {
            for entry in serde_json::from_str::<Vec<serde_json::Value>>(data)? {
                if entry["detached"] == true
                    && let Some(id) = entry["sessionId"].as_str()
                {
                    detached.insert(id.to_owned());
                }
            }
        }
    }
    Ok(())
}

#[test]
fn archive_only_quiescent_branches_and_invalidate_room_and_catalog_views() {
    use maka_event_log::{ROOT_MIGRATIONS, migration};
    use rusqlite::params;
    use uuid::Uuid;

    let db = Connection::open_in_memory().unwrap();
    let mut all = [ROOT_MIGRATIONS, crate::MIGRATIONS].concat();
    all.sort_by_key(|m| m.version);
    migration::run(&db, &all[..all.partition_point(|m| m.version < 118)]).unwrap();
    let owner = json!({"deployment":Uuid::new_v4(),"namespace":[Uuid::new_v4()]}).to_string();
    let spec = crate::ContentBlob::json(&json!({}))
        .unwrap()
        .store(&db)
        .unwrap();
    for (id, parent) in [
        ("done", "manager"),
        ("external", "done"),
        ("empty", "external"),
        ("live", "manager"),
        ("watched", "live"),
        ("busy", "manager"),
        ("running", "busy"),
        ("queue", "manager"),
        ("queued", "queue"),
        ("pinned", "manager"),
        ("pin", "pinned"),
        ("restored", "manager"),
        ("kept", "restored"),
        ("other", "ordinary"),
        ("former", ""),
        ("before", "former"),
        ("after", "former"),
        ("cursor", "former"),
        ("legacy", "ancient"),
        ("tombstone", "not-baka"),
        ("room", ""),
    ] {
        let created = if id == "after" { 4 } else { 1 };
        let updated = if matches!(id, "kept" | "former") {
            3
        } else {
            created
        };
        db.execute(
            "INSERT INTO session_control(id,fingerprint,revision,created_at,updated_at,archived,configuration)
             VALUES(?1,?1,1,?2,?3,0,?4)",
            params![id,created,updated,json!({"parentSessionId":parent,"pinned":id=="pin"}).to_string()],
        ).unwrap();
        db.execute(
            "INSERT INTO session_creations(session_id,creation_id,fingerprint,command,ready)
             VALUES(?1,?1,?1,'{}',1)",
            [id],
        )
        .unwrap();
        if parent.is_empty() {
            continue;
        }
        db.execute(
            "INSERT INTO agent_run_specs(run,schema_version,owner,session,spec_content_id)
             VALUES(?1,1,?2,?1,?3)",
            params![id, owner, spec],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_runs(run,schema_version,owner,session,admission_sequence,local,
             revision,control_version,stopped,terminal,tokens,retries,cancelled_by_risk,replans)
             VALUES(?1,1,?2,?1,1,1,1,1,0,?3,0,0,0,'{}')",
            params![id, owner, (id != "running").then_some(r#""failed""#)],
        )
        .unwrap();
    }
    db.execute_batch(r#"
        INSERT INTO plugin_data(package_id,scope_id,key,revision,value_json) VALUES
            ('maka.baka','profile','baka',1,'{"sessionId":"manager"}'),
            ('maka.baka','profile','former/former',1,'{}'),
            ('maka.baka','profile','former/not-baka',2,NULL),
            ('maka.baka','profile','outbox/ancient/head',1,'{}'),
            ('maka.baka','profile','watch/watched',1,'{"mode":"direct"}'),
            ('maka.baka','profile','watch/done',3,NULL),
            ('maka.baka','profile','watch/before',3,NULL),
            ('maka.baka','profile','watch/legacy',3,NULL),
            ('maka.baka','profile','watch/cursor',3,NULL),
            ('maka.baka','profile','cursor/maka://root/local/session/cursor',1,'{}'),
            ('maka.baka','profile','watch/tombstone',3,NULL);
        INSERT INTO agent_rooms(session,owner,revision) VALUES('room','{}',7);
        INSERT INTO agent_room_members(owner,session,member_session,added_at) VALUES('{}','room','external',1);
        INSERT INTO agent_queue_items(session,request,message,owner,position,lane,state,entry_json)
            SELECT session,'req','msg',owner,1,'followup','pending','{}' FROM agent_runs WHERE session='queued';
        INSERT INTO agent_facts(id,run,revision,schema_version,at,body_content_id)
            SELECT 'fact',run,1,1,1,spec_content_id FROM agent_run_specs WHERE session='external';
        INSERT INTO agent_external_effects(run,operation,task,revision,pending,body)
            VALUES('external','op','task',1,1,'{"descriptor":{"digest":"sha256:abcd","bytes":1},"admitted":false,"cleanup":{"kind":"unconfirmed"}}');
        INSERT INTO agent_catalog_sessions(owner,session,last_sequence,terminal_sequence)
            SELECT owner,session,9,8 FROM agent_runs WHERE session='empty';
    "#).unwrap();
    let revisions = || {
        db.query_row(
            "SELECT s.revision,a.revision,r.revision FROM session_catalog_revision s,
             agent_catalog_revision a,agent_rooms r WHERE r.session='room'",
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )
        .unwrap()
    };
    let (sessions, agent, room) = revisions();
    migration::run(&db, &all).unwrap();
    let archived = db
        .prepare("SELECT id FROM session_control WHERE archived=1 ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(archived, ["before", "done", "empty", "external", "legacy"]);
    let read: i64 = db.query_row(
        "SELECT read_through FROM agent_catalog_controls WHERE session='empty' AND read_message IS NULL",
        [],
        |r| r.get(0),
    ).unwrap();
    assert_eq!(read, 9);
    assert_eq!(revisions(), (sessions + 1, agent + 2, room + 1));
}
