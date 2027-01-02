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

use std::collections::{HashMap, HashSet};

use maka_agent_facts::artifact::content_digest;
use maka_event_log::StoreError;
use maka_plugin_core::operation::OperationResult;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

pub(super) fn migrate(c: &Connection) -> Result<(), StoreError> {
    // Probe the result index instead of decoding every application request.
    let mut ids = c.prepare(
        "SELECT prefix, qualified FROM detached_chat_candidates
         UNION ALL
         SELECT substr(key,1,instr(key,'work_item/')-1), substr(key,instr(key,'work_item/')+length('work_item/'))
         FROM plugin_data WHERE package_id='maka.baka' AND scope_id='profile' AND value_json IS NULL
           AND (key GLOB 'work_item/work_*' OR key GLOB 'ma_*_work_item/work_*')",
    )?;
    let mut receipt = c.prepare(
        "INSERT INTO detached_receipts
         SELECT ?1, ?2, maka_content_text(o.request_json,o.request_encoding) ->> '$.source.stateDomain',
                json_object('deployment',o.deployment,'namespace',json(o.namespace))
         FROM contents b CROSS JOIN application_operations o INDEXED BY operation_content_refs
         ON o.outcome_content_id=b.id WHERE b.content_sha256=?3
           AND maka_content_text(o.request_json,o.request_encoding) ->> '$.method'='changeBakaWorkItem'
           AND (maka_content_text(o.request_json,o.request_encoding) ->> '$.input.kind'='detach_item'
                OR (?2 NOT GLOB 'work_*' AND maka_content_text(o.request_json,o.request_encoding) ->> '$.input.kind'='detach'))",
    )?;
    let mut rows = ids.query([])?;
    while let Some(row) = rows.next()? {
        let prefix: String = row.get(0)?;
        let id: String = row.get(1)?;
        let result = OperationResult::Success {
            value: serde_json::json!({"id":id}),
        };
        receipt.execute(params![
            prefix,
            id,
            content_digest(&serde_json::to_vec(&result)?)
        ])?;
    }

    restore_group_members(c)?;
    let changed = c.execute(
        "INSERT INTO plugin_data(package_id,scope_id,key,revision,value_json)
         SELECT 'maka.baka','profile',d.prefix||'chat/'||d.session,1,'true'
         FROM detached_chat_candidates d JOIN detached_receipts r
           ON r.prefix=d.prefix AND r.id=d.qualified
         WHERE r.domain=d.domain ON CONFLICT(package_id,scope_id,key) DO NOTHING",
        [],
    )?;
    c.execute_batch("DROP TABLE detached_chat_candidates; DROP TABLE detached_receipts")?;
    if changed != 0 {
        c.execute(
            "UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1",
            [],
        )?;
    }
    Ok(())
}

// Usage keeps the local tool completion sequence even after cold storage has
// moved the call and result out of the hot tables. Check hot managers first
// so a resolved group never needs an archive read.
fn restore_group_members(c: &Connection) -> Result<(), StoreError> {
    let mut scopes = c.prepare(
        "SELECT prefix,domain,owner,json_group_array(id) FROM detached_receipts
         WHERE id GLOB 'work_*' GROUP BY prefix,domain,owner",
    )?;
    let mut managers = c.prepare(
        "SELECT n.id,n.session,a.namespace_id IS NOT NULL AS frozen
         FROM plugin_data b CROSS JOIN agent_namespaces n
           ON n.owner=?1 AND n.session=substr(b.key,length(?2||'former/')+1)
         LEFT JOIN agent_session_archives a ON a.namespace_id=n.id
         WHERE b.package_id='maka.baka' AND b.scope_id='profile'
           AND b.key GLOB ?2||'former/*' AND b.value_json IS NOT NULL
         ORDER BY frozen",
    )?;
    let mut rows = scopes.query([])?;
    while let Some(scope) = rows.next()? {
        let mut detached = DetachedGroups {
            prefix: scope.get(0)?,
            domain: scope.get(1)?,
            owner: scope.get(2)?,
            remaining: serde_json::from_str(&scope.get::<_, String>(3)?)?,
        };
        let mut candidates = managers.query(params![detached.owner, detached.prefix])?;
        while !detached.remaining.is_empty()
            && let Some(row) = candidates.next()?
        {
            detached.restore_manager(c, row.get(0)?, &row.get::<_, String>(1)?, row.get(2)?)?;
        }
    }
    Ok(())
}

struct DetachedGroups {
    prefix: String,
    domain: String,
    owner: String,
    remaining: HashSet<String>,
}

impl DetachedGroups {
    fn restore_manager(
        &mut self,
        c: &Connection,
        ns: i64,
        session: &str,
        frozen: bool,
    ) -> Result<(), StoreError> {
        let prefix = self.prefix.as_str();
        let domain = self.domain.as_str();
        let owner = self.owner.as_str();
        // No archive payload is read until the retained usage index
        // confirms a successful local GroupWork in this manager.
        let mut calls = c.prepare_cached(
            "SELECT u.run,substr(u.request,length('tool:'||u.run||':')+1),v.sequence
             FROM agent_usage_calls u CROSS JOIN agent_usage_results v ON v.request=u.request
             WHERE u.namespace_id=?1 AND u.source='fact' AND u.name='GroupWork' AND v.outcome='success'
             ORDER BY v.sequence DESC",
        )?;
        let mut calls = calls
            .query_map([ns], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?
            .peekable();
        if calls.peek().is_none() {
            return Ok(());
        }
        let archive = if frozen {
            let payload: Vec<u8> = c.query_row(
                "SELECT payload FROM agent_session_archives WHERE namespace_id=?1",
                [ns],
                |r| r.get(0),
            )?;
            Some(crate::cold_archive::decode_archive(&payload)?)
        } else {
            None
        };
        let blobs = archive.as_ref().map(|a| a.blobs_by_digest());
        let tools = archive.as_ref().map(|a| a.tool_bodies());
        let read_json = |digest: &str| -> Result<Option<Value>, StoreError> {
            let hot;
            let bytes = if let Some(blobs) = &blobs {
                blobs.get(digest).copied()
            } else {
                hot = maka_event_log::content::read(c, digest)?;
                hot.as_deref()
            };
            Ok(bytes.map(serde_json::from_slice).transpose()?)
        };
        let mut members = HashMap::new();
        let mut restore = c.prepare_cached("INSERT INTO detached_receipts VALUES(?1,?2,?3,?4)")?;
        let mut cursor = c.prepare_cached(
            "SELECT cursor_live FROM detached_chat_candidates WHERE prefix=?1 AND qualified=?2 AND domain=?3",
        )?;
        // Tool requests use tool:<run>:<tool key>. The last successful
        // GroupWork replaces the whole member list, including an empty one.
        while !self.remaining.is_empty()
            && let Some(call) = calls.next()
        {
            let (run, key, seq) = call?;
            let tool: Value = if let Some(tools) = &tools {
                let Some(body) = tools.get(&(run.as_str(), key.as_str())) else {
                    continue;
                };
                serde_json::from_str(body)?
            } else {
                let hot = c
                    .prepare_cached("SELECT maka_content_text(body,body_encoding) FROM agent_tools WHERE run=?1 AND key=?2")?
                    .query_row([run, key], |r| r.get::<_, String>(0))
                    .optional()?;
                let Some(body) = hot.as_deref() else { continue };
                serde_json::from_str(body)?
            };
            let Some(digest) = tool["localReturned"]["result"]["digest"].as_str() else {
                continue;
            };
            let Some(output) = read_json(digest)? else {
                continue;
            };
            let Some(id) = output["body"]["output"]["value"]["id"].as_str() else {
                continue;
            };
            if !self.remaining.remove(id) {
                continue;
            }
            let Some(ids) = tool["call"]["input"]["data"]["memberSessionIds"].as_array() else {
                continue;
            };
            for id in ids.iter().filter_map(|v| v.as_str()) {
                let qualified = if id.starts_with("maka://") {
                    id.to_owned()
                } else {
                    format!("maka://root/{domain}/session/{id}")
                };
                let live: Option<bool> = cursor
                    .query_row(params![prefix, qualified, domain], |r| r.get(0))
                    .optional()?;
                match live {
                    Some(true) => {
                        restore.execute(params![prefix, qualified, domain, owner])?;
                    }
                    Some(false) => {
                        members.insert(qualified, seq);
                    }
                    None => (),
                }
            }
        }
        // A live cursor is pending delivery. After consumption require
        // the manager's later detached fact, not a watch tombstone alone.
        let Some(first_group) = members.values().min() else {
            return Ok(());
        };
        let mut deltas = c.prepare_cached(
            "SELECT r.admission_sequence,maka_content_text(spec.payload,spec.encoding) ->> '$.workFactsDelta.digest'
             FROM agent_runs r INDEXED BY agent_runs_session
             CROSS JOIN agent_run_specs s ON s.run=r.run
             CROSS JOIN contents spec ON spec.id=s.spec_content_id
             WHERE r.owner=?1 AND r.session=?2 AND r.local=1 AND r.admission_sequence>?3
             ORDER BY r.admission_sequence",
        )?;
        let mut runs = deltas.query(params![owner, session, first_group])?;
        while !members.is_empty()
            && let Some(run) = runs.next()?
        {
            let sequence: i64 = run.get(0)?;
            let Some(digest) = run.get::<_, Option<String>>(1)? else {
                continue;
            };
            let Some(delta) = read_json(&digest)? else {
                continue;
            };
            let Some(data) = delta["content"]["text"]
                .as_str()
                .and_then(|s| s.strip_prefix("<work_facts_delta>\n"))
                .and_then(|s| s.lines().next())
            else {
                continue;
            };
            for fact in serde_json::from_str::<Vec<Value>>(data)? {
                if fact["rootId"] != domain || fact["detached"] != true {
                    continue;
                }
                let Some(id) = fact["sessionId"].as_str() else {
                    continue;
                };
                let qualified = format!("maka://root/{domain}/session/{id}");
                if members.get(&qualified).is_some_and(|&seq| sequence > seq) {
                    members.remove(&qualified);
                    restore.execute(params![prefix, qualified, domain, owner])?;
                    if frozen {
                        restore_v118_member(c, ns, owner, id)?;
                    }
                }
            }
        }
        Ok(())
    }
}

// v118 could not read a frozen manager's detached delta. Its automatic
// archive left updated_at unchanged and no retirement, as checked by v121.
// Never undo a subsequent user archive or a removal.
fn restore_v118_member(
    c: &Connection,
    manager: i64,
    owner: &str,
    member: &str,
) -> Result<(), StoreError> {
    let changed = c
        .prepare_cached(
            "UPDATE session_control SET archived=0
             WHERE id=?1 AND archived=1 AND updated_at=created_at AND catalog_unpinned=1
               AND NOT EXISTS (SELECT 1 FROM session_retirements WHERE session_id=?1)
               AND EXISTS (
                   SELECT 1 FROM agent_session_archives a JOIN _sqlx_migrations m ON m.version=118
                   WHERE a.namespace_id=?2 AND a.archived_at_ms < (unixepoch(m.installed_on)+1)*1000
               )",
        )?
        .execute(params![member, manager])?;
    if changed != 0 {
        // v118 marked the worker read during the same migration. Only
        // undo its synthetic tail decision within the recorded execution
        // window. Earlier reads and lineage remain canonical.
        let removed = c.execute(
            "DELETE FROM agent_catalog_events
             WHERE owner=?1 AND session=?2
               AND revision=(SELECT revision FROM agent_catalog_controls WHERE owner=?1 AND session=?2)
               AND event_json ->> 'kind'='read_through'
               AND command_json ->> 'expectedMessageId' IS NULL
               AND EXISTS (
                   SELECT 1 FROM _sqlx_migrations m JOIN agent_session_archives a ON a.namespace_id=?3
                   WHERE m.version=118 AND at >= a.archived_at_ms
                     AND at >= unixepoch(m.installed_on)*1000 - m.execution_time/1000000
                     AND at < (unixepoch(m.installed_on)+1)*1000
               )",
            params![owner, member, manager],
        )?;
        if removed != 0 {
            c.execute(
                "UPDATE agent_catalog_controls SET revision=revision-1,
                    (read_through, read_message) = (
                        SELECT coalesce(event ->> 'through_sequence',0),event ->> 'message_id'
                        FROM (SELECT (SELECT event_json FROM agent_catalog_events
                              WHERE owner=?1 AND session=?2 AND event_json ->> 'kind'='read_through'
                              ORDER BY revision DESC LIMIT 1) AS event)
                    )
                 WHERE owner=?1 AND session=?2",
                params![owner, member],
            )?;
        }
        maka_event_log::sessions::advance_revision(c, member)?;
        maka_event_log::sessions::bump_rooms_containing_member(c, member)?;
    }
    Ok(())
}
