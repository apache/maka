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

use crate::{Change, ContentBlob, sql, store::Mode};
use maka_agent_facts::{
    durable::{ExecutionIdentity, Fact},
    external_effects::{ExternalEffectEvent, ExternalEffectKey},
};
use maka_event_log::{StoreError, content::decode_inline_text_with_conn};
use maka_plugin_core::operation::{
    OperationCleanup, OperationOutcome, OperationReply, Receipt, RecoveryRef,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

pub(super) fn migrate(c: &Connection) -> Result<(), StoreError> {
    for (table, column) in [
        ("session_control", "configuration"),
        ("application_sources", "input_json"),
    ] {
        let mut select = c.prepare(&format!(
            "SELECT rowid,{column} FROM {table} WHERE rowid>? AND instr({column}, 'cua_')>0 ORDER BY rowid LIMIT 1"
        ))?;
        let mut update = c.prepare(&format!("UPDATE {table} SET {column}=? WHERE rowid=?"))?;
        let mut after = 0;
        while let Some(row) = select.query([after])?.next()? {
            after = row.get::<_, i64>(0)?;
            let mut value: Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
            let changed = if table == "session_control" {
                tools(value.get_mut("tools"))
            } else {
                source(&mut value)
            };
            if changed {
                update.execute(params![serde_json::to_string(&value)?, after])?;
            }
        }
    }
    queue(c)?;
    operations(c)
}

fn tool_name(tool: &Value) -> Option<&str> {
    tool.as_str().or_else(|| tool.get("name")?.as_str())
}

fn tools(value: Option<&mut Value>) -> bool {
    let Some(Value::Array(list)) = value else {
        return false;
    };
    if !list
        .iter()
        .any(|item| matches!(tool_name(item), Some("cua_repl" | "cua_reset")))
    {
        return false;
    }
    let mut replacement = None;
    let mut existing = std::collections::BTreeSet::new();
    for item in std::mem::take(list) {
        match tool_name(&item) {
            Some("cua_reset") => (),
            Some("cua_repl") => {
                replacement.get_or_insert((list.len(), item));
            }
            Some("Desktop") if !existing.insert("Desktop") => (),
            Some("Browser") if !existing.insert("Browser") => (),
            _ => list.push(item),
        }
    }
    if let Some((position, item)) = replacement {
        let missing = [
            (
                "Desktop",
                "desktop",
                "Inspect and control desktop applications.",
            ),
            ("Browser", "browser", "Inspect and control browser tabs."),
        ]
        .into_iter()
        .filter(|(name, ..)| !existing.contains(name))
        .map(|(name, method, description)| {
            if item.is_string() {
                json!(name)
            } else {
                json!({
                    "name": name, "method": method, "description": description,
                    "target": item["target"], "confirmation": item["confirmation"],
                    "result": "computer", "nestable": true,
                    "presentation": format!("maka.workspace.Computer@1/{method}")
                })
            }
        });
        list.splice(position..position, missing);
    }
    true
}

fn source(value: &mut Value) -> bool {
    let mut changed = false;
    if let Some(base) = value.get_mut("base") {
        changed |= overrides(base);
    }
    if let Some(Value::Object(nodes)) = value.get_mut("instances") {
        for node in nodes.values_mut() {
            if node["package"]["package"]["id"] == "maka.agent"
                || node["package"]["id"] == "maka.agent"
            {
                changed |= tools(node.pointer_mut("/configuration/values/tools"));
            }
            changed |= overrides(node);
        }
    }
    changed
}

fn overrides(node: &mut Value) -> bool {
    let Some(Value::Array(overrides)) = node.get_mut("overrides") else {
        return false;
    };
    let mut changed = false;
    for patch in overrides {
        let target = patch["path"]
            .as_array()
            .and_then(|p| p.last())
            .and_then(Value::as_str);
        if patch["package"]["id"] != "maka.agent" && target != Some("agent") {
            continue;
        }
        changed |= tools(patch.pointer_mut("/configuration/tools"));
        if let Some(Value::Array(fields)) = patch.get_mut("configurationFields") {
            for field in fields {
                if field["path"] == json!(["tools"]) {
                    changed |= tools(field.get_mut("value"));
                }
            }
        }
    }
    changed
}

fn queue(c: &Connection) -> Result<(), StoreError> {
    // Delivered requests must still match the frozen RunSpec during history replay.
    let mut sessions = c.prepare(
        "SELECT DISTINCT session FROM agent_queue_items
         WHERE state='pending' AND instr(entry_json,'cua_')>0 AND session>? ORDER BY session LIMIT 1",
    )?;
    let mut events = c.prepare(
        "SELECT e.revision,e.body_content_id,maka_content_text(b.payload,b.encoding)
         FROM agent_queue_items i
         JOIN agent_history_queue_requests h USING(session,request)
         JOIN agent_queue_events e ON e.session=h.session AND e.revision=h.revision
         JOIN contents b ON b.id=e.body_content_id
         WHERE i.session=? AND i.state='pending' AND instr(i.entry_json,'cua_')>0",
    )?;
    let mut session = String::new();
    while let Some(next) = sessions
        .query_row([&session], |r| r.get::<_, String>(0))
        .optional()?
    {
        session = next;
        let mut changed = false;
        let mut rows = events.query([&session])?;
        while let Some(row) = rows.next()? {
            let raw: String = row.get(2)?;
            let mut event: Value = serde_json::from_str(&raw)?;
            let allowed = tools(event.pointer_mut("/edit/request/spec/allowedTools"));
            let required = tools(event.pointer_mut("/edit/request/requiredTools"));
            if allowed || required {
                let id = ContentBlob::json(&event)?.store(c)?;
                c.execute("UPDATE agent_queue_events SET body_content_id=? WHERE session=? AND revision=?",
                    params![id,session,row.get::<_,i64>(0)?])?;
                c.execute(
                    "INSERT OR IGNORE INTO pending_content_releases(content_id) VALUES(?)",
                    [row.get::<_, i64>(1)?],
                )?;
                changed = true;
            }
        }
        drop(rows);
        if changed {
            crate::queue::rebuild_session(c, &session)?;
        }
    }
    Ok(())
}

const DIAGNOSTIC: &str = "The previous computer session ended before the result was recorded. Check the current state before taking another action.";

fn operations(c: &Connection) -> Result<(), StoreError> {
    let mut select = c.prepare(
        "SELECT rowid,request_json,request_encoding,deployment,namespace,operation
         FROM application_operations WHERE rowid>? AND outcome_json->>'$.kind'='unresolved'
         ORDER BY rowid LIMIT 1",
    )?;
    let mut intent = c.prepare(
        "SELECT reference_json,reference_encoding,recovery_json,recovery_encoding
         FROM application_intents WHERE deployment=? AND consumer=? AND operation=?",
    )?;
    let mut update = c.prepare(
        "UPDATE application_operations SET outcome_json=?,outcome_content_id=NULL,cleanup_json=?
         WHERE deployment=? AND namespace=? AND operation=?",
    )?;
    let outcome = json!({"kind":"unknown","diagnostic":DIAGNOSTIC}).to_string();
    let cleanup = serde_json::to_string(&OperationCleanup::Confirmed)?;
    let mut after = 0;
    while let Some(row) = select.query([after])?.next()? {
        after = row.get::<_, i64>(0)?;
        let request: Value = serde_json::from_str(&decode_inline_text_with_conn(
            c,
            row.get_ref(1)?,
            row.get(2)?,
        )?)?;
        if request["contract"]["name"] != "maka.workspace.Computer"
            || request["contract"]["version"] != 1
            || request["export"] != "computer"
            || !matches!(request["method"].as_str(), Some("evaluate" | "reset"))
        {
            continue;
        }
        let deployment: String = row.get(3)?;
        let namespace: String = row.get(4)?;
        let operation: String = row.get(5)?;
        // The native evaluator lived inside the previous Host. Exclusive Root ownership
        // proves that executor ended, not whether its desktop side effects took place.
        update.execute(params![outcome, cleanup, deployment, namespace, operation])?;
        let mut intents = intent.query(params![
            deployment,
            serde_json::to_string(&request["consumer"])?,
            operation
        ])?;
        if let Some(i) = intents.next()? {
            let reference: RecoveryRef =
                serde_json::from_str(&decode_inline_text_with_conn(c, i.get_ref(0)?, i.get(1)?)?)?;
            let recovery: Value =
                serde_json::from_str(&decode_inline_text_with_conn(c, i.get_ref(2)?, i.get(3)?)?)?;
            if recovery["kind"] == "agent_native_tool" && recovery["version"] == 1 {
                if reference.operation.to_string() != operation
                    || reference.source.deployment.to_string() != deployment
                    || serde_json::to_string(&reference.namespace)? != namespace
                    || reference.method != request["method"]
                    || reference.export != "computer"
                    || serde_json::to_value(&reference.contract)? != request["contract"]
                {
                    return Err(StoreError::EventConflict);
                }
                observe(c, reference, &recovery["correlation"])?;
            }
        }
    }
    Ok(())
}

fn unknown<R>(reference: RecoveryRef) -> OperationReply<R> {
    OperationReply {
        reference,
        receipt: Receipt::Recorded {
            outcome: OperationOutcome::Unknown {
                diagnostic: DIAGNOSTIC.into(),
            },
            cleanup: OperationCleanup::Confirmed,
        },
    }
}

fn observe(c: &Connection, reference: RecoveryRef, correlation: &Value) -> Result<(), StoreError> {
    let execution: ExecutionIdentity = serde_json::from_value(correlation["execution"].clone())?;
    let operation: &str = correlation["operationId"]
        .as_str()
        .ok_or(StoreError::EventConflict)?;
    let run = execution.run_id;
    let at = sql::now()?;
    let mut changes = Vec::new();
    if let Some(external) = operation.strip_prefix("external:") {
        let (task, id) = external.split_once(':').ok_or(StoreError::EventConflict)?;
        let key: ExternalEffectKey = serde_json::from_value(json!({"task":task,"operation":id}))?;
        let body: Option<String> = c.query_row(
            "SELECT body FROM agent_external_effects WHERE run=? AND task=? AND operation=? AND pending=1",
            params![run.to_string(),task,id], |r| r.get(0)).optional()?;
        let Some(body) = body else { return Ok(()) };
        let effect: crate::external_effects::ExternalEffect = serde_json::from_str(&body)?;
        if effect.reference.is_none() {
            changes.push(Change::new(
                Fact::ExternalEffect {
                    event: ExternalEffectEvent::Bound {
                        key,
                        reference: reference.clone(),
                    },
                },
                at,
            ));
        }
        changes.push(Change::new(
            Fact::ExternalEffect {
                event: ExternalEffectEvent::Observed {
                    key,
                    observation: unknown(reference),
                },
            },
            at,
        ));
    } else {
        let body: Option<String> = c.query_row(
            "SELECT maka_content_text(body,body_encoding) FROM agent_tools WHERE run=? AND key=? AND pending=1",
            params![run.to_string(),operation], |r| r.get(0)).optional()?;
        let Some(body) = body else { return Ok(()) };
        let tool: crate::fold::Tool = serde_json::from_str(&body)?;
        if tool.original.is_none() {
            changes.push(Change::new(
                Fact::ToolOriginalBound {
                    tool: tool.key.clone(),
                    reference: reference.clone(),
                },
                at,
            ));
        }
        changes.push(Change::new(
            Fact::OperationObserved {
                tool: tool.key,
                reply: unknown(reference),
            },
            at,
        ));
    }
    sql::append(
        c,
        run,
        None,
        &changes,
        sql::AppendMaterial {
            contents: &[],
            precomputed_facts: &[],
            artifacts: &crate::artifacts::ArtifactBatch::default(),
        },
        &Mode::Late,
        None,
    )?;
    Ok(())
}
