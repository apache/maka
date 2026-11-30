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

use maka_agent_facts::durable::{BackendSpec, RunOwner};
use maka_event_log::{
    StoreError,
    sessions::authority::{self, AuthorityChange},
};
use rusqlite::{Connection, OptionalExtension, params};

pub(crate) fn configure(c: &Connection) -> Result<(), StoreError> {
    authority::register_revocation(c, authority_changed)
}

const BINDING_GRANT: &str = "SELECT owner,session FROM agent_memory_automatic_sessions
    INDEXED BY agent_memory_automatic_enabled_binding
    WHERE enabled=1 AND json_extract(permission_basis,'$.binding.id')=? LIMIT 1";

pub(super) fn authority_changed(
    c: &Connection,
    change: AuthorityChange<'_>,
) -> Result<(), StoreError> {
    let (session, check_backend) = match change {
        AuthorityChange::WorkspaceBinding(id) => {
            let id = id.to_string();
            let mut query = c.prepare_cached(BINDING_GRANT)?;
            // Each revoked grant leaves the partial index. Even a shared binding
            // needs no in-memory list of Sessions and never visits disabled grants.
            while let Some((owner, session)) = query
                .query_row([&id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .optional()?
            {
                disable(c, &owner, &session)?;
            }
            return Ok(());
        }
        AuthorityChange::SessionUnavailable(session) => (session, false),
        AuthorityChange::Configuration {
            session,
            previous,
            current,
        } => {
            let backend = &current["backend"]["kind"];
            if current["incognito"] == true
                || !current["parentSessionId"].is_null()
                || !current["tools"].is_null()
                || (!backend.is_null() && backend != "model")
                || previous["workspace"]["id"] != current["workspace"]["id"]
                || previous["boundary_revision"] != current["boundary_revision"]
                || previous["workspace"]["permissionEpochAtAttach"]
                    != current["workspace"]["permissionEpochAtAttach"]
            {
                (session, false)
            } else if backend.is_null() && !previous["backend"]["kind"].is_null() {
                (session, true)
            } else {
                return Ok(());
            }
        }
    };
    let owners = c
        .prepare_cached(
            "SELECT owner FROM agent_memory_automatic_sessions WHERE session=? AND enabled=1",
        )?
        .query_map([session], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for owner in owners {
        if check_backend {
            let id: RunOwner = serde_json::from_str(&owner)?;
            if matches!(
                crate::store::latest_message_backend(c, &id, session)?,
                None | Some((_, BackendSpec::Model { .. }))
            ) {
                continue;
            }
        }
        disable(c, &owner, session)?;
    }
    Ok(())
}

pub(crate) fn implicit_backend(
    c: &Connection,
    owner: &str,
    session: &str,
) -> Result<(), StoreError> {
    let implicit: bool = c.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM agent_memory_automatic_sessions a JOIN session_control s ON s.id=a.session
         WHERE a.owner=? AND a.session=? AND a.enabled=1 AND s.configuration->>'$.backend.kind' IS NULL)",
    )?.query_row(params![owner, session], |r| r.get(0))?;
    if implicit {
        disable(c, owner, session)?;
    }
    Ok(())
}

pub(super) fn history_tail(c: &Connection, owner: &str, session: &str) -> Result<i64, StoreError> {
    Ok(c.prepare_cached(
        "SELECT h.sequence FROM agent_namespaces n JOIN agent_session_history h ON h.namespace_id=n.id
         WHERE n.owner=? AND n.session=? ORDER BY h.sequence DESC LIMIT 1",
    )?.query_row(params![owner, session], |r| r.get(0)).optional()?.unwrap_or(0))
}

pub(crate) fn disable(c: &Connection, owner: &str, session: &str) -> Result<bool, StoreError> {
    let state = c.prepare_cached(
        "SELECT settled_through,work_through,work_operation,attempts FROM agent_memory_automatic_sessions
         WHERE owner=? AND session=? AND enabled=1",
    )?.query_row(params![owner, session], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?, row.get::<_, Option<String>>(2)?, row.get::<_, i64>(3)?))
    }).optional()?;
    let Some((mut settled, work, operation, attempts)) = state else {
        return Ok(false);
    };
    let mut receipt = c.prepare_cached(
        "INSERT INTO agent_memory_automatic_receipts
           (owner,session,after_sequence,through_sequence,outcome,reason,operation,attempts)
         VALUES(?,?,?,?,'skipped','automatic memory disabled',?,?)",
    )?;
    if let Some(work) = work {
        receipt.execute(params![owner, session, settled, work, operation, attempts])?;
        settled = work;
    }
    let tail = history_tail(c, owner, session)?;
    if tail > settled {
        receipt.execute(params![
            owner,
            session,
            settled,
            tail,
            Option::<String>::None,
            0
        ])?;
        settled = tail;
    }
    c.prepare_cached(
        "UPDATE agent_memory_automatic_sessions SET enabled=0,epoch=epoch+1,settled_through=?3,
            pending_through=NULL,pending_route=NULL,work_through=NULL,work_digest=NULL,
            work_operation=NULL,work_route=NULL,attempts=0,claimed=0 WHERE owner=?1 AND session=?2",
    )?
    .execute(params![owner, session, settled])?;
    c.prepare_cached("DELETE FROM agent_memory_automatic_marks WHERE owner=? AND session=?")?
        .execute(params![owner, session])?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_permission_revocation_visits_only_matching_memory_grants() {
        let mut db = rusqlite::Connection::open_in_memory().unwrap();
        let migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(crate::MIGRATIONS)
            .copied()
            .collect();
        maka_event_log::migration::run(&db, &migrations).unwrap();
        let target = "00000000-0000-4000-8000-000000000001";
        let other = "00000000-0000-4000-8000-000000000002";
        for binding in [target, other] {
            db.execute(
                "INSERT INTO workspace_bindings VALUES (?1,'owner',?1,'{}',0,0)",
                [binding],
            )
            .unwrap();
        }
        db.execute("INSERT INTO session_control(id,fingerprint,revision,created_at,updated_at,archived,configuration)
                    VALUES('target','fixture',1,0,0,0,'{}')", []).unwrap();
        let revoke = |db: &mut Connection| {
            db.execute("INSERT INTO agent_memory_automatic_sessions
                (owner,session,enabled,epoch,master_epoch,permission_basis,project,enabled_after,settled_through)
                VALUES('owner','target',1,1,0,json_object('binding',json_object('id',?)),'project',0,0)
                ON CONFLICT(owner,session) DO UPDATE SET enabled=1", [target]).unwrap();
            let ticks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let count = ticks.clone();
            db.progress_handler(
                1,
                Some(move || {
                    count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    false
                }),
            )
            .unwrap();
            let tx = db.transaction().unwrap();
            authority_changed(
                &tx,
                AuthorityChange::WorkspaceBinding(target.parse().unwrap()),
            )
            .unwrap();
            tx.commit().unwrap();
            db.progress_handler(0, None::<fn() -> bool>).unwrap();
            let enabled: bool = db.query_row("SELECT enabled FROM agent_memory_automatic_sessions WHERE owner='owner' AND session='target'", [], |r| r.get(0)).unwrap();
            assert!(!enabled);
            ticks.load(std::sync::atomic::Ordering::Relaxed)
        };
        let initial = revoke(&mut db);
        db.execute(
            "WITH RECURSIVE numbers(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM numbers WHERE n<4096)
             INSERT INTO session_control(id,fingerprint,revision,created_at,updated_at,archived,configuration)
             SELECT 's-'||n,'fixture',1,0,0,0,json_object('workspace',json_object('id',
                    CASE WHEN n%2=0 THEN ?1 ELSE ?2 END)) FROM numbers",
            [target, other],
        ).unwrap();
        db.execute(
            "INSERT INTO agent_memory_automatic_sessions
                    (owner,session,enabled,epoch,master_epoch,permission_basis,project,enabled_after,settled_through)
             SELECT 'owner',id,1,1,0,json_object('boundaryRevision',0,'binding',
                    json_object('id',?1,'permissionEpoch',0)), 'other-project',0,0
             FROM session_control WHERE configuration->>'$.workspace.id'=?1",
            [other],
        ).unwrap();
        let populated = revoke(&mut db);
        let unaffected: i64 = db
            .query_row(
                "SELECT count(*) FROM agent_memory_automatic_sessions WHERE enabled=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(unaffected, 2048);
        assert!(
            populated <= initial * 2,
            "revocation grew from {initial} to {populated} VM steps"
        );
    }
}
