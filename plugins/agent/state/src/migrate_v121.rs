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
    artifact::content_digest,
    durable::{RunId, RunOwner},
};
use maka_event_log::{StoreError, sessions::bump_rooms_containing_member};
use maka_plugin_core::operation::OperationResult;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

struct Candidate {
    session: String,
    owner: Option<String>,
    kind: String,
    remote_root: Option<String>,
    remote_binding: Option<String>,
}

struct OperationsEvidence {
    detached: HashSet<String>,
    remote_archived: HashSet<(String, String, String)>,
}

pub(super) fn migrate(c: &Connection) -> Result<(), StoreError> {
    restore_scheduled_workers(c)?;
    c.execute_batch("DROP TABLE v121_scheduled_worker_candidates")?;
    preserve_standalone_archived_work_items(c)?;
    rewrite_pending_remote_archive_outbox(c)?;
    clear_retired_archive_reports(c)?;
    Ok(())
}

fn restore_scheduled_workers(c: &Connection) -> Result<(), StoreError> {
    let mut stmt = c.prepare(
        "SELECT session, owner, kind, remote_root, remote_binding
         FROM v121_scheduled_worker_candidates
         ORDER BY session",
    )?;
    let candidates: Vec<Candidate> = stmt
        .query_map([], |r| {
            Ok(Candidate {
                session: r.get(0)?,
                owner: r.get(1)?,
                kind: r.get(2)?,
                remote_root: r.get(3)?,
                remote_binding: r.get(4)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    drop(stmt);
    if candidates.is_empty() {
        return Ok(());
    }

    let evidence = collect_operations_evidence(c, &candidates)?;

    let mut clear_tombstone = c.prepare(
        "DELETE FROM session_retirements
         WHERE session_id = ?1 AND remove_session = 0 AND completed = 1",
    )?;
    let mut unarchive = c.prepare(
        "UPDATE session_control
         SET archived = 0, revision = revision + 1
         WHERE id = ?1 AND archived = 1 AND revision < 9007199254740991",
    )?;
    let mut changed = false;
    for candidate in candidates {
        let eligible = match candidate.kind.as_str() {
            "local_v120" => true,
            "local_v118" => !evidence.detached.contains(&candidate.session),
            "remote_v120" => candidate
                .remote_root
                .zip(candidate.remote_binding)
                .is_some_and(|(root, binding)| {
                    evidence
                        .remote_archived
                        .contains(&(root, candidate.session.clone(), binding))
                }),
            _ => false,
        };
        if !eligible {
            continue;
        }
        clear_tombstone.execute([&candidate.session])?;
        if unarchive.execute([&candidate.session])? == 1 {
            bump_rooms_containing_member(c, &candidate.session)?;
            changed = true;
        }
    }
    if changed {
        c.execute_batch(
            "UPDATE session_catalog_revision SET revision = revision + 1 WHERE singleton = 1;
             UPDATE agent_catalog_revision SET revision = revision + 1 WHERE singleton = 1;",
        )?;
    }
    Ok(())
}

fn collect_operations_evidence(
    c: &Connection,
    candidates: &[Candidate],
) -> Result<OperationsEvidence, StoreError> {
    let has_v118 = candidates.iter().any(|item| item.kind == "local_v118");
    let has_remote = candidates.iter().any(|item| item.kind == "remote_v120");
    let mut detached = HashSet::new();
    let mut remote_archived = HashSet::new();
    if !has_v118 && !has_remote {
        return Ok(OperationsEvidence {
            detached,
            remote_archived,
        });
    }

    let remote_archive_inbox: HashSet<(String, String)> = if has_remote {
        let mut inbox_stmt = c.prepare(
            r#"SELECT source_root, op_id FROM agent_cross_root_inbox
               WHERE receipt_json = '{"Ok":null}'"#,
        )?;
        let set = inbox_stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        set
    } else {
        HashSet::new()
    };

    // Single pass over completed operations to gather both user detaches and exact
    // per-worker remote WorkBinding::Archive receipts without quadratic rescans.
    if has_v118 || !remote_archive_inbox.is_empty() {
        let mut ops = c.prepare(
            "SELECT maka_content_text(request_json, request_encoding)
             FROM application_operations
             WHERE outcome_json ->> '$.kind' = 'returned'",
        )?;
        let mut rows = ops.query([])?;
        while let Some(row) = rows.next()? {
            let raw: Option<String> = row.get(0)?;
            let Some(raw) = raw else { continue };
            let maybe_detach = has_v118 && raw.contains("changeBakaWorkItem");
            let maybe_remote_archive = !remote_archive_inbox.is_empty()
                && raw.contains("deliverRootOperation")
                && raw.contains("work_binding");
            if !maybe_detach && !maybe_remote_archive {
                continue;
            }
            let Ok(req) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            match req.get("method").and_then(Value::as_str) {
                Some("changeBakaWorkItem") if has_v118 => {
                    let Some(input) = req.get("input") else {
                        continue;
                    };
                    match input.get("kind").and_then(Value::as_str) {
                        Some("detach") => {
                            if let Some(session_id) = input.get("sessionId").and_then(Value::as_str)
                            {
                                detached.insert(session_id.to_owned());
                            }
                        }
                        Some("detach_item") => {
                            if let Some(id) = input.get("id").and_then(Value::as_str) {
                                let session = id
                                    .rsplit_once("/session/")
                                    .map_or(id, |(_, session_id)| session_id);
                                detached.insert(session.to_owned());
                            }
                        }
                        _ => {}
                    }
                }
                Some("deliverRootOperation") if !remote_archive_inbox.is_empty() => {
                    let Some(operation) = req.pointer("/input/operation") else {
                        continue;
                    };
                    let Some(source_root) = operation.get("sourceRoot").and_then(Value::as_str)
                    else {
                        continue;
                    };
                    let Some(op_id) = operation.get("opId").and_then(Value::as_str) else {
                        continue;
                    };
                    if !remote_archive_inbox.contains(&(source_root.to_owned(), op_id.to_owned())) {
                        continue;
                    }
                    let Some(action) = operation.get("action") else {
                        continue;
                    };
                    if action.get("kind").and_then(Value::as_str) != Some("work_binding") {
                        continue;
                    }
                    let Some(binding) = action.get("binding") else {
                        continue;
                    };
                    if binding.get("kind").and_then(Value::as_str) != Some("archive") {
                        continue;
                    }
                    let (Some(worker), Some(binding_id)) = (
                        action.get("workerSessionId").and_then(Value::as_str),
                        binding.get("bindingId").and_then(Value::as_str),
                    ) else {
                        continue;
                    };
                    remote_archived.insert((
                        source_root.to_owned(),
                        worker.to_owned(),
                        binding_id.to_owned(),
                    ));
                }
                _ => {}
            }
        }
    }

    // Check group detaches via indexed receipt lookup and work_facts_delta (matching migrate_v118).
    if has_v118 {
        let owners: HashSet<&str> = candidates
            .iter()
            .filter(|item| item.kind == "local_v118")
            .filter_map(|item| item.owner.as_deref())
            .collect();
        if !owners.is_empty() {
            let mut receipt = c.prepare(
                "SELECT 1 FROM contents b CROSS JOIN application_operations o INDEXED BY operation_content_refs
                 ON o.outcome_content_id = b.id WHERE b.content_sha256 = ?1
                   AND maka_content_text(o.request_json, o.request_encoding) ->> '$.method' = 'changeBakaWorkItem'
                   AND maka_content_text(o.request_json, o.request_encoding) ->> '$.input.kind' IN ('detach', 'detach_item')",
            )?;
            let mut groups = c.prepare(
                "SELECT substr(key, instr(key, 'work_item/') + length('work_item/')) FROM plugin_data
                 WHERE package_id = 'maka.baka' AND scope_id = 'profile' AND value_json IS NULL
                   AND (key GLOB 'work_item/work_*' OR key GLOB 'ma_*_work_item/work_*')",
            )?;
            let tombstoned_groups: Vec<String> = groups
                .query_map([], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            drop(groups);

            for owner_key in owners {
                let owner: RunOwner = serde_json::from_str(owner_key)?;
                let domain: Option<String> = c
                    .query_row(
                        "SELECT maka_content_text(request_json, request_encoding) ->> '$.source.stateDomain'
                         FROM application_operations WHERE deployment = ?1 AND namespace = ?2 LIMIT 1",
                        [
                            owner.deployment.to_string(),
                            serde_json::to_string(&owner.namespace)?,
                        ],
                        |r| r.get(0),
                    )
                    .optional()?;
                let Some(domain) = domain else { continue };
                let mut was_detached = |id: &str| -> Result<bool, StoreError> {
                    let result = OperationResult::Success {
                        value: json!({ "id": id }),
                    };
                    Ok(receipt.exists([content_digest(&serde_json::to_vec(&result)?)])?)
                };
                for item in candidates {
                    if item.kind == "local_v118"
                        && item.owner.as_deref() == Some(owner_key)
                        && !detached.contains(&item.session)
                        && was_detached(&format!("maka://root/{domain}/session/{}", item.session))?
                    {
                        detached.insert(item.session.clone());
                    }
                }
                for group_id in &tombstoned_groups {
                    if was_detached(group_id)? {
                        read_detached_members(c, owner_key, &mut detached)?;
                        break;
                    }
                }
            }
        }
    }

    Ok(OperationsEvidence {
        detached,
        remote_archived,
    })
}

fn read_detached_members(
    c: &Connection,
    owner: &str,
    detached: &mut HashSet<String>,
) -> Result<(), StoreError> {
    let mut deltas = c.prepare(
        "SELECT maka_content_text(delta.payload, delta.encoding) ->> '$.content.text'
         FROM agent_runs r INDEXED BY agent_runs_session
         CROSS JOIN agent_facts f ON f.sequence = r.admission_sequence
         CROSS JOIN agent_run_specs s ON s.run = r.run
         CROSS JOIN contents spec ON spec.id = s.spec_content_id
         CROSS JOIN contents delta ON delta.content_sha256 =
             maka_content_text(spec.payload, spec.encoding) ->> '$.workFactsDelta.digest'
         WHERE r.owner = ?1 AND r.local = 1 AND r.session IN (
             SELECT value_json ->> 'sessionId' FROM plugin_data
             WHERE package_id = 'maka.baka' AND scope_id = 'profile' AND value_json IS NOT NULL
               AND (key = 'baka' OR key GLOB 'ma_*_baka')
         )
           AND f.at >= coalesce((SELECT unixepoch(installed_on) * 1000 FROM _sqlx_migrations WHERE version = 115), 0)",
    )?;
    for row in deltas.query_map([owner], |r| r.get::<_, String>(0))? {
        let text = row?;
        if let Some(data) = text
            .strip_prefix(
                "<work_facts_delta>
",
            )
            .and_then(|s| s.lines().next())
        {
            for entry in serde_json::from_str::<Vec<Value>>(data)? {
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

fn preserve_standalone_archived_work_items(c: &Connection) -> Result<(), StoreError> {
    let mut select = c.prepare(
        "SELECT w.key,
                substr(w.key, 1, instr(w.key, 'watch/') - 1) AS prefix,
                substr(w.key, instr(w.key, 'watch/') + length('watch/')) AS worker,
                coalesce(w.value_json ->> 'mode', 'delegated') AS mode,
                s.updated_at
         FROM plugin_data w
         JOIN session_control s
           ON s.id = substr(w.key, instr(w.key, 'watch/') + length('watch/'))
          AND s.archived = 1
         WHERE w.package_id = 'maka.baka' AND w.scope_id = 'profile'
           AND w.value_json IS NOT NULL
           AND (w.key GLOB 'watch/*' OR w.key GLOB 'ma_*_watch/*')
           AND w.value_json ->> 'report' = 'archived'
           AND w.value_json ->> 'workItemId' IS NULL
           AND w.value_json -> 'remote' IS NULL",
    )?;
    let rows: Vec<(String, String, String, String, i64)> = select
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<Result<_, _>>()?;
    drop(select);
    if rows.is_empty() {
        return Ok(());
    }

    // Single pass over Baka cursor keys to map (prefix, worker) -> root_id in O(C).
    let mut worker_roots: HashMap<(String, String), String> = HashMap::new();
    let mut prefix_fallback: HashMap<String, String> = HashMap::new();
    let mut cursors = c.prepare(
        "SELECT c.key, (s.id IS NOT NULL) AS is_local
         FROM plugin_data c
         LEFT JOIN session_control s
           ON s.id = substr(c.key, instr(c.key, '/session/') + length('/session/'))
         WHERE c.package_id = 'maka.baka' AND c.scope_id = 'profile'
           AND (c.key GLOB 'cursor/maka://root/*/session/*'
                OR c.key GLOB 'ma_*_cursor/maka://root/*/session/*')",
    )?;
    let mut cursor_rows = cursors.query([])?;
    while let Some(row) = cursor_rows.next()? {
        let key: String = row.get(0)?;
        let is_local: bool = row.get(1)?;
        let Some((prefix, root, worker)) = parse_cursor_key(&key) else {
            continue;
        };
        worker_roots
            .entry((prefix.to_owned(), worker.to_owned()))
            .or_insert_with(|| root.to_owned());
        if is_local {
            prefix_fallback
                .entry(prefix.to_owned())
                .or_insert_with(|| root.to_owned());
        }
    }
    drop(cursor_rows);
    drop(cursors);

    let mut operation_fallback: Option<Option<String>> = None;
    let mut upsert_item = c.prepare(
        "INSERT INTO plugin_data(package_id, scope_id, key, revision, value_json)
         VALUES ('maka.baka', 'profile', ?1, 1, ?2)
         ON CONFLICT(package_id, scope_id, key) DO UPDATE
         SET value_json = excluded.value_json, revision = revision + 1
         WHERE value_json IS NULL",
    )?;
    let mut update_watch = c.prepare(
        "UPDATE plugin_data
         SET value_json = json_set(value_json, '$.workItemId', ?1, '$.report', 'idle'),
             revision = revision + 1
         WHERE package_id = 'maka.baka' AND scope_id = 'profile' AND key = ?2",
    )?;

    for (watch_key, prefix, worker, mode, updated_at) in rows {
        let root_id = worker_roots
            .get(&(prefix.clone(), worker.clone()))
            .or_else(|| prefix_fallback.get(&prefix))
            .cloned()
            .or_else(|| {
                if operation_fallback.is_none() {
                    operation_fallback = Some(
                        c.query_row(
                            "SELECT maka_content_text(request_json, request_encoding) ->> '$.source.stateDomain'
                             FROM application_operations
                             WHERE maka_content_text(request_json, request_encoding) ->> '$.source.stateDomain' IS NOT NULL
                             LIMIT 1",
                            [],
                            |r| r.get::<_, String>(0),
                        )
                        .optional()
                        .ok()
                        .flatten(),
                    );
                }
                operation_fallback.as_ref().and_then(|v| v.clone())
            });
        let Some(root_id) = root_id else {
            continue;
        };
        let item_id = format!("maka://root/{root_id}/session/{worker}");
        let item_key = format!("{prefix}work_item/{item_id}");
        let item_json = json!({
            "id": item_id,
            "mode": mode,
            "statusOverride": Value::Null,
            "members": [{ "rootId": root_id, "sessionId": worker }],
            "choiceIds": {},
            "mutedNeedsYou": false,
            "updatedAt": u64::try_from(updated_at).unwrap_or(0),
        });
        upsert_item.execute(params![item_key, item_json.to_string()])?;
        update_watch.execute(params![item_id, watch_key])?;
    }
    Ok(())
}

fn parse_cursor_key(key: &str) -> Option<(&str, &str, &str)> {
    let (prefix, rest) = key.split_once("cursor/maka://root/")?;
    let (root, worker) = rest.split_once("/session/")?;
    (!root.is_empty() && !worker.is_empty()).then_some((prefix, root, worker))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MarkReadDeliveryRequest {
    request_digest: String,
    operation: MarkReadOperation,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MarkReadOperation {
    op_id: Uuid,
    source_root: String,
    target_root: String,
    hop_count: u8,
    action: MarkReadAction,
}

#[derive(Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum MarkReadAction {
    WorkBinding {
        manager_session_id: String,
        worker_session_id: String,
        binding: MarkReadBinding,
    },
}

#[derive(Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum MarkReadBinding {
    MarkRead { binding_id: Uuid, run: RunId },
}

fn mark_read_op_id(binding_id: Uuid, run: RunId) -> Uuid {
    let run_str = run.to_string();
    let mut digest = Sha256::new();
    digest.update(binding_id.as_bytes());
    for field in ["mark_read", run_str.as_str()] {
        digest.update((field.len() as u64).to_be_bytes());
        digest.update(field.as_bytes());
    }
    let bytes: [u8; 32] = digest.finalize().into();
    uuid::Builder::from_custom_bytes(bytes[..16].try_into().expect("16 digest bytes")).into_uuid()
}

fn rewrite_pending_remote_archive_outbox(c: &Connection) -> Result<(), StoreError> {
    let mut pending_stmt = c.prepare(
        "SELECT owner, op_id, target_root, request_json
         FROM agent_cross_root_outbox
         WHERE next_attempt IS NOT NULL
           AND request_json ->> '$.operation.action.kind' = 'work_binding'
           AND request_json ->> '$.operation.action.binding.kind' = 'archive'",
    )?;
    let pending: Vec<(String, String, Option<String>, String)> = pending_stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;
    drop(pending_stmt);
    if pending.is_empty() {
        return Ok(());
    }

    // Only convert archive entries whose watch is still actively awaiting that archive.
    let mut archiving_watches = HashSet::new();
    let mut watch_stmt = c.prepare(
        "SELECT value_json ->> '$.report.archiving'
         FROM plugin_data
         WHERE package_id = 'maka.baka' AND scope_id = 'profile'
           AND value_json IS NOT NULL
           AND (key GLOB 'watch/*' OR key GLOB 'ma_*_watch/*')
           AND value_json ->> 'mode' = 'delegated'
           AND coalesce(value_json ->> 'adopted', 0) = 0
           AND json_type(value_json, '$.report') = 'object'
           AND value_json ->> '$.report.archiving' IS NOT NULL",
    )?;
    for row in watch_stmt.query_map([], |r| r.get::<_, String>(0))? {
        archiving_watches.insert(row?);
    }
    drop(watch_stmt);

    let mut delete_old = c.prepare(
        "DELETE FROM agent_cross_root_outbox
         WHERE owner = ?1 AND op_id = ?2 AND next_attempt IS NOT NULL",
    )?;
    let mut insert_mark_read = c.prepare(
        "INSERT OR IGNORE INTO agent_cross_root_outbox(owner, op_id, target_root, request_json, next_attempt)
         VALUES (?1, ?2, ?3, ?4, 0)",
    )?;

    for (owner, old_op_id, target_root, request_json) in pending {
        delete_old.execute(params![&owner, &old_op_id])?;
        if !archiving_watches.contains(&old_op_id) {
            continue;
        }
        let Ok(parsed) = serde_json::from_str::<Value>(&request_json) else {
            continue;
        };
        let Some(op) = parsed.get("operation") else {
            continue;
        };
        let (Some(source_root), Some(op_target_root), Some(action)) = (
            op.get("sourceRoot").and_then(Value::as_str),
            op.get("targetRoot").and_then(Value::as_str),
            op.get("action"),
        ) else {
            continue;
        };
        let hop_count = op
            .get("hopCount")
            .and_then(Value::as_u64)
            .and_then(|v| u8::try_from(v).ok())
            .unwrap_or(0);
        let (Some(manager_session_id), Some(worker_session_id), Some(binding)) = (
            action.get("managerSessionId").and_then(Value::as_str),
            action.get("workerSessionId").and_then(Value::as_str),
            action.get("binding"),
        ) else {
            continue;
        };
        let Some(binding_id) = binding
            .get("bindingId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            continue;
        };
        let Some(run) = binding
            .get("run")
            .and_then(|v| serde_json::from_value::<RunId>(v.clone()).ok())
        else {
            continue;
        };
        let new_op_id = mark_read_op_id(binding_id, run);
        let operation = MarkReadOperation {
            op_id: new_op_id,
            source_root: source_root.to_owned(),
            target_root: op_target_root.to_owned(),
            hop_count,
            action: MarkReadAction::WorkBinding {
                manager_session_id: manager_session_id.to_owned(),
                worker_session_id: worker_session_id.to_owned(),
                binding: MarkReadBinding::MarkRead { binding_id, run },
            },
        };
        let request_digest = content_digest(&serde_json::to_vec(&operation)?);
        let delivery = MarkReadDeliveryRequest {
            request_digest,
            operation,
        };
        let target = target_root.as_deref().unwrap_or(op_target_root);
        insert_mark_read.execute(params![
            &owner,
            new_op_id.to_string(),
            target,
            serde_json::to_string(&delivery)?,
        ])?;
    }
    Ok(())
}

fn clear_retired_archive_reports(c: &Connection) -> Result<(), StoreError> {
    c.execute_batch(
        "UPDATE plugin_data
         SET value_json = json_set(value_json, '$.report', 'idle'),
             revision = revision + 1
         WHERE package_id = 'maka.baka' AND scope_id = 'profile'
           AND value_json IS NOT NULL
           AND (key GLOB 'watch/*' OR key GLOB 'ma_*_watch/*')
           AND (value_json ->> 'report' = 'archived' OR json_type(value_json, '$.report') = 'object');",
    )?;
    Ok(())
}
