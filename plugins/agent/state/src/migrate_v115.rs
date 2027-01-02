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

//! Atomic forward migration (v115) renaming Baka's legacy `bot` terminology in
//! RootStore:
//! - `plugin_data` (`maka.bot` -> `maka.baka`, including tombstones, with strict
//!   conflict rejection and `bot-worker/{worker}/{run}` wake-dedup reconciliation)
//! - `maka.agent.scheduler/profile` (`discovery/active` `Job.bot` -> `Job.baka`,
//!   `task:*` `pauseSource: "bot"` -> `"baka"`)
//! - Application packages, sources, launch grants, operation contracts, operations,
//!   and caller intents (via `maka_event_log::applications::migrate_v115`)
//! - Structured historical facts, content-addressed blobs, `prefix_digest` chains,
//!   `agent_recall_heads`, `agent_recall_messages.origin_json`, active history
//!   snapshots & checkpoints, and cold session archives (`agent_session_archives`).
//!
//! Strictly transforms known structured JSON fields by schema/tag/path; never
//! runs blind string replacement over user prose, code, attachments, model text,
//! or third-party channel data.

use crate::{
    ContentBlob,
    session_history::{
        chain_prefix_digest, decode_prefix_digest, encode_prefix_digest, seed_prefix_digest,
    },
};
use maka_agent_facts::durable::{ContentRef, RunOwner};
use maka_event_log::{
    StoreError,
    applications::migrate_v115::{self as app_v115, rewrite_bot_quote_id},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

fn invalid(msg: impl Into<String>) -> StoreError {
    StoreError::InvalidTransition(msg.into())
}

pub(super) fn migrate(c: &Connection) -> Result<(), StoreError> {
    let baka_sessions = migrate_plugin_data_baka(c)?;
    migrate_scheduler_plugin_data(c)?;
    app_v115::migrate_bot_to_baka(c)?;
    migrate_structured_history_and_blobs(c, &baka_sessions)?;
    reconcile_baka_watch_notified_boundary(c)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 1. plugin_data: maka.bot -> maka.baka (tombstones preserved, conflict aborts)
// ---------------------------------------------------------------------------

fn migrate_plugin_data_key(key: &str) -> String {
    if key == "bot" {
        "baka".to_owned()
    } else if let Some(prefix) = key.strip_suffix("_bot") {
        format!("{prefix}_baka")
    } else {
        key.to_owned()
    }
}

fn transform_dismissed_by_in_resolution(res: &mut Value) -> bool {
    if let Some(obj) = res.as_object_mut()
        && obj.get("dismissedBy").and_then(Value::as_str) == Some("bot")
    {
        obj.insert("dismissedBy".to_owned(), Value::String("baka".to_owned()));
        return true;
    }
    false
}

fn transform_baka_plugin_data_value(key: &str, raw: &str) -> Result<Option<String>, StoreError> {
    // Only outbox head/message/call/open_choices JSON can hold dismissedBy = "bot"
    let is_outbox = key.contains("outbox/");
    if !is_outbox || !raw.contains(r#""bot""#) {
        return Ok(None);
    }
    let mut val: Value = serde_json::from_str(raw)?;
    let mut changed = false;
    if key.ends_with("/head") {
        if let Some(cr) = val.get_mut("choiceResolution")
            && let Some(res) = cr.get_mut("resolution")
        {
            changed |= transform_dismissed_by_in_resolution(res);
        }
        if let Some(Value::Array(list)) = val.get_mut("choiceResolutions") {
            for item in list {
                if let Some(res) = item.get_mut("resolution") {
                    changed |= transform_dismissed_by_in_resolution(res);
                }
            }
        }
    } else if key.contains("/message/") || key.contains("/call/") {
        if let Some(choices) = val.get_mut("choices")
            && let Some(res) = choices.get_mut("resolution")
        {
            changed |= transform_dismissed_by_in_resolution(res);
        }
        if let Some(message) = val.get_mut("message")
            && let Some(choices) = message.get_mut("choices")
            && let Some(res) = choices.get_mut("resolution")
        {
            changed |= transform_dismissed_by_in_resolution(res);
        }
    } else if key.ends_with("/open_choices")
        && let Some(list) = val.as_array_mut()
    {
        for item in list {
            if let Some(choices) = item.get_mut("choices")
                && let Some(res) = choices.get_mut("resolution")
            {
                changed |= transform_dismissed_by_in_resolution(res);
            }
        }
    }
    if changed {
        Ok(Some(serde_json::to_string(&val)?))
    } else {
        Ok(None)
    }
}

fn migrate_plugin_data_baka(c: &Connection) -> Result<HashSet<String>, StoreError> {
    let mut baka_sessions = HashSet::new();
    let mut select = c.prepare(
        "SELECT rowid, scope_id, key, revision, value_json
         FROM plugin_data
         WHERE package_id = 'maka.bot' AND rowid > ?1
         ORDER BY rowid LIMIT 1",
    )?;
    let mut check_conflict = c.prepare(
        "SELECT EXISTS(
            SELECT 1 FROM plugin_data
            WHERE package_id = 'maka.baka' AND scope_id = ?1 AND key = ?2
        )",
    )?;
    let mut insert_new = c.prepare(
        "INSERT INTO plugin_data(package_id, scope_id, key, revision, value_json)
         VALUES ('maka.baka', ?1, ?2, ?3, ?4)",
    )?;
    let mut delete_old = c.prepare("DELETE FROM plugin_data WHERE rowid = ?1")?;

    let mut after = 0i64;
    while let Some(row) = select.query([after])?.next()? {
        after = row.get(0)?;
        let scope_id: String = row.get(1)?;
        let old_key: String = row.get(2)?;
        let revision: i64 = row.get(3)?;
        let value_json: Option<String> = row.get(4)?;

        let new_key = migrate_plugin_data_key(&old_key);
        let conflict: bool =
            check_conflict.query_row(params![&scope_id, &new_key], |r| r.get(0))?;
        if conflict {
            return Err(invalid(format!(
                "v115 plugin_data key conflict migrating maka.bot/{scope_id}/{old_key} -> maka.baka/{scope_id}/{new_key}"
            )));
        }

        let next_value = match value_json {
            Some(raw) => match transform_baka_plugin_data_value(&old_key, &raw)? {
                Some(updated) => Some(updated),
                None => Some(raw),
            },
            None => None,
        };

        if scope_id == "profile" {
            if let Some((_, session_id)) = new_key.split_once("former/") {
                if !session_id.is_empty() {
                    baka_sessions.insert(session_id.to_owned());
                }
            } else if let Some((_, rest)) = new_key.split_once("outbox/") {
                if let Some((session_id, _)) = rest.split_once('/')
                    && !session_id.is_empty()
                {
                    baka_sessions.insert(session_id.to_owned());
                }
            } else if (new_key == "baka" || new_key.ends_with("_baka"))
                && let Some(raw) = next_value.as_deref()
                && let Ok(val) = serde_json::from_str::<Value>(raw)
                && let Some(session_id) = val.get("sessionId").and_then(Value::as_str)
                && !session_id.is_empty()
            {
                baka_sessions.insert(session_id.to_owned());
            }
        }
        insert_new.execute(params![&scope_id, &new_key, revision, next_value])?;
        delete_old.execute([after])?;
    }
    Ok(baka_sessions)
}

/// Closes the crash window between enqueuing a legacy `bot-worker/{worker}/{run}`
/// notification into the Baka session queue and updating `watch/{worker}.notified`.
/// Because post-v115 wake uses `baka-worker/{worker}/{run}`, any already-enqueued
/// legacy wake for the worker's latest terminal run must be recorded in `watch.notified`
/// during migration so restart will not double-wake Baka.
fn reconcile_baka_watch_notified_boundary(c: &Connection) -> Result<(), StoreError> {
    let mut baka_stmt = c.prepare(
        "SELECT key, value_json FROM plugin_data
         WHERE package_id = 'maka.baka' AND scope_id = 'profile'
           AND (key = 'baka' OR key LIKE '%_baka')
           AND value_json IS NOT NULL",
    )?;
    let baka_sessions: Vec<(String, String)> = baka_stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .filter_map(|r| {
            let (key, raw) = match r {
                Ok(v) => v,
                Err(e) => return Some(Err(e.into())),
            };
            let prefix = key.strip_suffix("baka").unwrap_or("").to_owned();
            let val: Value = match serde_json::from_str(&raw) {
                Ok(v) => v,
                Err(e) => return Some(Err(e.into())),
            };
            val.get("sessionId")
                .and_then(Value::as_str)
                .map(|sid| Ok((prefix, sid.to_owned())))
        })
        .collect::<Result<_, StoreError>>()?;
    drop(baka_stmt);

    if baka_sessions.is_empty() {
        return Ok(());
    }

    let mut watch_stmt = c.prepare(
        "SELECT key, revision, value_json FROM plugin_data
         WHERE package_id = 'maka.baka' AND scope_id = 'profile'
           AND key LIKE ?1 ESCAPE '\\' AND value_json IS NOT NULL",
    )?;
    let mut latest_terminal = c.prepare(
        "SELECT run FROM agent_runs
         WHERE session = ?1 AND terminal IS NOT NULL
         ORDER BY admission_sequence DESC LIMIT 1",
    )?;
    let mut has_queue_item = c.prepare(
        "SELECT EXISTS(
            SELECT 1 FROM agent_queue_items WHERE session = ?1 AND request = ?2
        )",
    )?;
    let mut update_watch = c.prepare(
        "UPDATE plugin_data SET revision = ?1, value_json = ?2
         WHERE package_id = 'maka.baka' AND scope_id = 'profile' AND key = ?3",
    )?;

    for (prefix, baka_session) in baka_sessions {
        let escaped_prefix = prefix
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let pattern = format!("{escaped_prefix}watch/%");
        let watch_prefix = format!("{prefix}watch/");
        let watches: Vec<(String, i64, String)> = watch_stmt
            .query_map([&pattern], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<Result<_, _>>()?;
        for (key, revision, raw) in watches {
            let Some(worker) = key.strip_prefix(&watch_prefix) else {
                continue;
            };
            let mut val: Value = serde_json::from_str(&raw)?;
            let current_notified = val
                .get("notified")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let Some(run) = latest_terminal
                .query_row([worker], |r| r.get::<_, String>(0))
                .optional()?
            else {
                continue;
            };
            if current_notified.as_deref() == Some(run.as_str()) {
                continue;
            }
            let legacy_req_id = hex::encode(Sha256::digest(
                format!("bot-worker/{worker}/{run}").as_bytes(),
            ))[..32]
                .to_owned();
            let already_enqueued: bool =
                has_queue_item.query_row(params![&baka_session, &legacy_req_id], |r| r.get(0))?;
            if already_enqueued {
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("notified".to_owned(), Value::String(run));
                } else {
                    val = json!({ "notified": run });
                }
                update_watch.execute(params![revision + 1, serde_json::to_string(&val)?, &key])?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 2. plugin_data: maka.agent.scheduler/profile (discovery/active & task:*)
// ---------------------------------------------------------------------------

fn transform_discovery_job(val: &mut Value) -> bool {
    let mut changed = false;
    match val {
        Value::Object(map) => {
            if map.contains_key("fire_id")
                && map.contains_key("task_id")
                && let Some(bot_val) = map.remove("bot")
            {
                map.entry("baka".to_owned()).or_insert(bot_val);
                changed = true;
            }
            for child in map.values_mut() {
                changed |= transform_discovery_job(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                changed |= transform_discovery_job(item);
            }
        }
        _ => {}
    }
    changed
}

fn transform_scheduler_task(val: &mut Value) -> bool {
    let mut changed = false;
    if let Some(obj) = val.as_object_mut() {
        for key in ["pauseSource", "pause_source"] {
            if obj.get(key).and_then(Value::as_str) == Some("bot") {
                obj.insert(key.to_owned(), Value::String("baka".to_owned()));
                changed = true;
            }
        }
    }
    changed
}

fn migrate_scheduler_plugin_data(c: &Connection) -> Result<(), StoreError> {
    let mut select = c.prepare(
        "SELECT rowid, key, value_json
         FROM plugin_data
         WHERE package_id = 'maka.agent.scheduler' AND scope_id = 'profile'
           AND value_json IS NOT NULL AND rowid > ?1
           AND (key = 'discovery/active' OR key LIKE '%/discovery/active' OR key LIKE '%_discovery/active'
                OR key LIKE 'task:%' OR key LIKE '%_task:%')
         ORDER BY rowid LIMIT 1",
    )?;
    let mut update = c.prepare("UPDATE plugin_data SET value_json = ?1 WHERE rowid = ?2")?;

    let mut after = 0i64;
    while let Some(row) = select.query([after])?.next()? {
        after = row.get(0)?;
        let key: String = row.get(1)?;
        let raw: String = row.get(2)?;
        if !raw.contains(r#""bot""#) {
            continue;
        }
        let mut val: Value = serde_json::from_str(&raw)?;
        let changed = if key.ends_with("discovery/active") {
            transform_discovery_job(&mut val)
        } else {
            transform_scheduler_task(&mut val)
        };
        if changed {
            update.execute(params![serde_json::to_string(&val)?, after])?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. Structured JSON transformers (shared with cold_archive migration)
// ---------------------------------------------------------------------------

pub(crate) fn transform_quote_ref(val: &mut Value) -> bool {
    let Some(obj) = val.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    if let Some(Value::String(id)) = obj.get("sourceMessageId")
        && let Some(next) = rewrite_bot_quote_id(id)
    {
        obj.insert("sourceMessageId".to_owned(), Value::String(next));
        changed = true;
    }
    if let Some(Value::Object(transcript)) = obj.get_mut("transcript")
        && let Some(Value::Array(items)) = transcript.get_mut("items")
    {
        for item in items {
            if let Some(item_obj) = item.as_object_mut() {
                if let Some(Value::String(id)) = item_obj.get("sourceMessageId")
                    && let Some(next) = rewrite_bot_quote_id(id)
                {
                    item_obj.insert("sourceMessageId".to_owned(), Value::String(next));
                    changed = true;
                }
                if let Some(Value::Array(quotes)) = item_obj.get_mut("quotes") {
                    for q in quotes {
                        changed |= transform_quote_ref(q);
                    }
                }
            }
        }
    }
    changed
}

pub(crate) fn transform_message_input(val: &mut Value) -> bool {
    let Some(obj) = val.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    if let Some(Value::Array(quotes)) = obj.get_mut("quotes") {
        for q in quotes {
            changed |= transform_quote_ref(q);
        }
    }
    if let Some(Value::Array(forwarded)) = obj.get_mut("forwarded") {
        for f in forwarded {
            changed |= transform_quote_ref(f);
        }
    }
    changed
}

pub(crate) fn transform_message_origin(val: &mut Value) -> bool {
    let Some(obj) = val.as_object_mut() else {
        return false;
    };
    if obj.get("kind").and_then(Value::as_str) == Some("bot_worker") {
        obj.insert("kind".to_owned(), Value::String("baka_worker".to_owned()));
        return true;
    }
    false
}

/// Transforms a serialized `DeliveredMessage` (all snake_case fields:
/// `message_id`, `content`, `submitted_content_digest`, `origin`).
/// Preserves `submitted_content_digest` as immutable original submission evidence.
pub(crate) fn transform_delivered_message(val: &mut Value) -> bool {
    let Some(obj) = val.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    if let Some(origin) = obj.get_mut("origin") {
        changed |= transform_message_origin(origin);
    }
    if let Some(content) = obj.get_mut("content") {
        changed |= transform_message_input(content);
    }
    changed
}

/// Transforms a serialized `RootSourceMessage`, where `message: DeliveredMessage`
/// is `#[serde(flatten)]` and all fields are snake_case (`origin`, `content`,
/// `unprepared_content`, `submitted_content_digest`).
pub(crate) fn transform_root_source_message(val: &mut Value) -> bool {
    let mut changed = transform_delivered_message(val);
    if let Some(obj) = val.as_object_mut()
        && let Some(unprepared) = obj.get_mut("unprepared_content")
    {
        changed |= transform_message_input(unprepared);
    }
    changed
}

pub(crate) fn transform_decision_fields(val: &mut Value) -> bool {
    let Some(obj) = val.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    if let Some(surface) = obj.get("surface").and_then(Value::as_str) {
        let next = match surface {
            "bot" => Some("baka"),
            "bot_wake" => Some("baka_wake"),
            _ => None,
        };
        if let Some(next) = next {
            obj.insert("surface".to_owned(), Value::String(next.to_owned()));
            changed = true;
        }
    }
    if obj.get("origin").and_then(Value::as_str) == Some("bot_worker") {
        obj.insert("origin".to_owned(), Value::String("baka_worker".to_owned()));
        changed = true;
    }
    if let Some(v) = obj.remove("botOpenChoicesDigest") {
        obj.entry("bakaOpenChoicesDigest".to_owned()).or_insert(v);
        changed = true;
    }
    changed
}

fn remap_content_ref_with<F>(val: &mut Value, lookup_sha: &mut F) -> Result<bool, StoreError>
where
    F: FnMut(&str) -> Result<Option<(String, u64)>, StoreError>,
{
    let Some(obj) = val.as_object_mut() else {
        return Ok(false);
    };
    let Some(sha) = obj.get("digest").and_then(Value::as_str).map(str::to_owned) else {
        return Ok(false);
    };
    if !obj.contains_key("bytes") {
        return Ok(false);
    }
    if let Some((new_sha, new_bytes)) = lookup_sha(&sha)?
        && (new_sha != sha || obj.get("bytes").and_then(Value::as_u64) != Some(new_bytes))
    {
        obj.insert("digest".to_owned(), Value::String(new_sha));
        obj.insert("bytes".to_owned(), Value::from(new_bytes));
        return Ok(true);
    }
    Ok(false)
}

/// Recursively remaps any `ContentRef` (`{"digest": "sha256:...", "bytes": N}`)
/// objects whose digest appears in the remapped-content index.
pub(crate) fn remap_all_content_refs<F>(
    val: &mut Value,
    lookup_sha: &mut F,
) -> Result<bool, StoreError>
where
    F: FnMut(&str) -> Result<Option<(String, u64)>, StoreError>,
{
    match val {
        Value::Object(map) => {
            if map.len() == 2
                && map
                    .get("digest")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.starts_with("sha256:"))
                && map.get("bytes").and_then(Value::as_u64).is_some()
            {
                return remap_content_ref_with(val, lookup_sha);
            }
            let mut changed = false;
            for v in map.values_mut() {
                changed |= remap_all_content_refs(v, lookup_sha)?;
            }
            Ok(changed)
        }
        Value::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= remap_all_content_refs(item, lookup_sha)?;
            }
            Ok(changed)
        }
        _ => Ok(false),
    }
}

/// Transforms a serialized `RunInput` (`#[serde(tag = "kind", rename_all = "snake_case")]`):
/// - `RunInput::Message { content, request_fingerprint, source_messages }`
/// - `RunInput::HistorySource { source, resume_discovery }` and any other embedded `ContentRef`.
pub(crate) fn transform_run_input_json<F>(
    val: &mut Value,
    lookup_sha: &mut F,
) -> Result<bool, StoreError>
where
    F: FnMut(&str) -> Result<Option<(String, u64)>, StoreError>,
{
    let Some(obj) = val.as_object_mut() else {
        return Ok(false);
    };
    let mut changed = false;
    if let Some(content) = obj.get_mut("content") {
        changed |= transform_message_input(content);
    }
    if let Some(Value::Array(source_messages)) = obj.get_mut("source_messages") {
        for msg in source_messages {
            changed |= transform_root_source_message(msg);
        }
    }
    changed |= remap_all_content_refs(val, lookup_sha)?;
    Ok(changed)
}

pub(crate) fn transform_projection_json<F>(
    val: &mut Value,
    lookup_sha: &mut F,
) -> Result<bool, StoreError>
where
    F: FnMut(&str) -> Result<Option<(String, u64)>, StoreError>,
{
    let mut changed = transform_decision_fields(val);
    changed |= remap_all_content_refs(val, lookup_sha)?;
    Ok(changed)
}

#[derive(Clone, Debug)]
struct SourceCutChange {
    old_cut: String,
    new_cut: String,
    old_current: String,
    new_current: String,
}

fn transform_request_source_json<F>(
    val: &mut Value,
    mut lookup_cut: F,
) -> Result<Option<SourceCutChange>, StoreError>
where
    F: FnMut(&str, &str, u64) -> Result<Option<String>, StoreError>,
{
    let old_cut = val
        .pointer("/cut/digest")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let old_current = val
        .pointer("/current/digest")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let Some(obj) = val.as_object_mut() else {
        return Ok(None);
    };
    let mut new_cut = old_cut.clone();
    let mut new_current = old_current.clone();
    let mut changed = false;

    for (field, target_new) in [("cut", &mut new_cut), ("current", &mut new_current)] {
        if let Some(cut_obj) = obj.get_mut(field).and_then(Value::as_object_mut)
            && let (Some(owner_val), Some(session), Some(through_seq)) = (
                cut_obj.get("owner"),
                cut_obj.get("session").and_then(Value::as_str),
                cut_obj.get("throughSequence").and_then(Value::as_u64),
            )
            && through_seq > 0
        {
            let owner_json = serde_json::to_string(owner_val)?;
            if let Some(updated) = lookup_cut(&owner_json, session, through_seq)?
                && cut_obj.get("digest").and_then(Value::as_str) != Some(updated.as_str())
            {
                cut_obj.insert("digest".to_owned(), Value::String(updated.clone()));
                *target_new = updated;
                changed = true;
            }
        }
    }

    if changed {
        Ok(Some(SourceCutChange {
            old_cut,
            new_cut,
            old_current,
            new_current,
        }))
    } else {
        Ok(None)
    }
}

fn transform_request_spec_json<F>(
    val: &mut Value,
    cut_change: Option<&SourceCutChange>,
    lookup_sha: &mut F,
) -> Result<bool, StoreError>
where
    F: FnMut(&str) -> Result<Option<(String, u64)>, StoreError>,
{
    let old_proj_sha = val
        .pointer("/projection/digest")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let old_eff_sha = val
        .get("effectiveSourceDigest")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let mut changed = remap_all_content_refs(val, lookup_sha)?;

    if let Some(obj) = val.as_object_mut() {
        if let Some(chg) = cut_change
            && chg.new_cut != chg.old_cut
            && obj.get("sourceDigest").and_then(Value::as_str) != Some(chg.new_cut.as_str())
        {
            obj.insert(
                "sourceDigest".to_owned(),
                Value::String(chg.new_cut.clone()),
            );
            changed = true;
        }

        let new_proj_sha = obj
            .get("projection")
            .and_then(|p| p.get("digest"))
            .and_then(Value::as_str)
            .map(str::to_owned);

        if let Some(ref old_eff) = old_eff_sha {
            let next_eff = if old_proj_sha.as_deref() == Some(old_eff.as_str())
                && new_proj_sha != old_proj_sha
            {
                new_proj_sha
            } else if let Some(chg) = cut_change
                && chg.new_current != chg.old_current
                && old_eff == &chg.old_current
            {
                Some(chg.new_current.clone())
            } else if let Some(chg) = cut_change
                && chg.new_cut != chg.old_cut
                && old_eff == &chg.old_cut
            {
                Some(chg.new_cut.clone())
            } else {
                None
            };
            if let Some(next_eff) = next_eff
                && obj.get("effectiveSourceDigest").and_then(Value::as_str)
                    != Some(next_eff.as_str())
            {
                obj.insert("effectiveSourceDigest".to_owned(), Value::String(next_eff));
                changed = true;
            }
        }
    }
    Ok(changed)
}

fn transform_compacted_context_json<F>(
    val: &mut Value,
    cut_change: Option<&SourceCutChange>,
    lookup_sha: &mut F,
) -> Result<bool, StoreError>
where
    F: FnMut(&str) -> Result<Option<(String, u64)>, StoreError>,
{
    let mut changed = remap_all_content_refs(val, lookup_sha)?;
    if let Some(chg) = cut_change
        && chg.new_cut != chg.old_cut
        && let Some(cp) = val.get_mut("checkpoint").and_then(Value::as_object_mut)
        && cp.get("source_digest").and_then(Value::as_str) != Some(chg.new_cut.as_str())
    {
        cp.insert(
            "source_digest".to_owned(),
            Value::String(chg.new_cut.clone()),
        );
        changed = true;
    }
    Ok(changed)
}

pub(crate) fn transform_fact_record_json<F>(
    val: &mut Value,
    lookup_sha: &mut F,
) -> Result<bool, StoreError>
where
    F: FnMut(&str) -> Result<Option<(String, u64)>, StoreError>,
{
    let Some(fact) = val.get_mut("fact").and_then(Value::as_object_mut) else {
        return Ok(false);
    };
    let kind = fact
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let mut changed = false;
    match kind.as_str() {
        "run_admitted" => {
            if let Some(spec) = fact.get_mut("spec") {
                changed |= remap_content_ref_with(spec, lookup_sha)?;
            }
        }
        "step_prepared" | "proactive_summary_prepared" => {
            if let Some(req) = fact.get_mut("request") {
                changed |= remap_content_ref_with(req, lookup_sha)?;
            }
        }
        "context_compacted" => {
            if let Some(baseline) = fact.get_mut("baseline") {
                changed |= remap_content_ref_with(baseline, lookup_sha)?;
            }
        }
        "external_steering" => {
            if let Some(event) = fact.get_mut("event") {
                changed |= remap_all_content_refs(event, lookup_sha)?;
                if let Some(origin) = event.get_mut("origin") {
                    changed |= transform_message_origin(origin);
                }
                if let Some(content) = event.get_mut("content") {
                    changed |= transform_message_input(content);
                }
            }
        }
        "host_tool_result_recorded" | "tool_original_bound" => {
            if let Some(result) = fact.get_mut("result") {
                changed |= remap_content_ref_with(result, lookup_sha)?;
            }
        }
        "operation_observed" => {
            if let Some(reply) = fact.get_mut("reply").and_then(Value::as_object_mut)
                && let Some(result) = reply.get_mut("result")
            {
                changed |= remap_all_content_refs(result, lookup_sha)?;
            }
        }
        "local_tool_returned" | "tool_result_accepted" | "blocker_resolved" => {
            changed |= remap_all_content_refs(val.get_mut("fact").unwrap(), lookup_sha)?;
        }
        _ => {}
    }
    Ok(changed)
}

// ---------------------------------------------------------------------------
// 4. Streaming / cursor-based content DAG & history migration (18 GiB safe)
// ---------------------------------------------------------------------------

fn read_content_bytes(c: &Connection, content_id: i64) -> Result<Vec<u8>, StoreError> {
    use std::io::Read;
    let mut reader = maka_event_log::content::open_by_id(c, content_id)?;
    let mut buf = Vec::with_capacity(usize::try_from(reader.len()).unwrap_or(0));
    reader.read_to_end(&mut buf)?;
    Ok(buf)
}

fn content_id_by_sha(c: &Connection, sha: &str) -> Result<Option<i64>, StoreError> {
    Ok(
        c.prepare_cached("SELECT id FROM contents WHERE content_sha256 = ?1")?
            .query_row([sha], |r| r.get(0))
            .optional()?,
    )
}

fn content_sha_by_id(c: &Connection, content_id: i64) -> Result<Option<String>, StoreError> {
    Ok(
        c.prepare_cached("SELECT content_sha256 FROM contents WHERE id = ?1")?
            .query_row([content_id], |r| r.get(0))
            .optional()?,
    )
}

fn record_content_remap(
    c: &Connection,
    old_id: i64,
    old_sha: &str,
    new_blob: &ContentBlob,
) -> Result<(i64, String, u64), StoreError> {
    let new_id = new_blob.store(c)?;
    let new_sha = new_blob.reference().digest.clone();
    let new_bytes = new_blob.reference().bytes;
    if new_id != old_id {
        c.prepare_cached(
            "INSERT OR IGNORE INTO v115_content_map(old_id, new_id, old_sha, new_sha, new_bytes)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?
        .execute(params![old_id, new_id, old_sha, &new_sha, new_bytes as i64])?;
        c.prepare_cached(
            "INSERT OR IGNORE INTO v115_sha_map(old_sha, new_id, new_sha, new_bytes)
             VALUES (?1, ?2, ?3, ?4)",
        )?
        .execute(params![old_sha, new_id, &new_sha, new_bytes as i64])?;
        c.prepare_cached("INSERT OR IGNORE INTO pending_content_releases(content_id) VALUES (?1)")?
            .execute([old_id])?;
    }
    Ok((new_id, new_sha, new_bytes))
}

fn lookup_remapped_sha(c: &Connection, old_sha: &str) -> Result<Option<(String, u64)>, StoreError> {
    Ok(
        c.prepare_cached("SELECT new_sha, new_bytes FROM v115_sha_map WHERE old_sha = ?1")?
            .query_row([old_sha], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
            })
            .optional()?,
    )
}

fn remap_pin_and_history_ref(
    c: &Connection,
    run: &str,
    old_id: i64,
    new_id: i64,
) -> Result<(), StoreError> {
    if old_id == new_id {
        return Ok(());
    }
    let has_pin: bool = c
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM agent_content_pins WHERE run = ?1 AND content_id = ?2)",
        )?
        .query_row(params![run, old_id], |r| r.get(0))?;
    if has_pin {
        c.prepare_cached(
            "INSERT OR IGNORE INTO agent_content_pins(run, content_id) VALUES (?1, ?2)",
        )?
        .execute(params![run, new_id])?;
        c.prepare_cached("DELETE FROM agent_content_pins WHERE run = ?1 AND content_id = ?2")?
            .execute(params![run, old_id])?;
    }
    let first_seq: Option<i64> = c
        .prepare_cached(
            "SELECT first_sequence FROM agent_history_content_refs WHERE run = ?1 AND content_id = ?2",
        )?
        .query_row(params![run, old_id], |r| r.get(0))
        .optional()?;
    if let Some(seq) = first_seq {
        c.prepare_cached(
            "INSERT INTO agent_history_content_refs(run, content_id, first_sequence)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(run, content_id) DO UPDATE SET first_sequence = MIN(first_sequence, excluded.first_sequence)",
        )?
        .execute(params![run, new_id, seq])?;
        c.prepare_cached(
            "DELETE FROM agent_history_content_refs WHERE run = ?1 AND content_id = ?2",
        )?
        .execute(params![run, old_id])?;
    }
    Ok(())
}

fn remap_queue_pin(
    c: &Connection,
    session: &str,
    request: &str,
    old_id: i64,
    new_id: i64,
) -> Result<(), StoreError> {
    if old_id == new_id {
        return Ok(());
    }
    c.prepare_cached(
        "INSERT OR IGNORE INTO agent_queue_content_pins(session, request, content_id) VALUES (?1, ?2, ?3)",
    )?
    .execute(params![session, request, new_id])?;
    c.prepare_cached(
        "DELETE FROM agent_queue_content_pins WHERE session = ?1 AND request = ?2 AND content_id = ?3",
    )?
    .execute(params![session, request, old_id])?;
    Ok(())
}

struct RemapIndex {
    sha_map: HashMap<String, (i64, String, u64)>,
    source_cut_changes: HashMap<String, SourceCutChange>,
    seen_sources: HashSet<String>,
    seen_inputs: HashSet<String>,
    seen_projections: HashSet<String>,
    affected_runs: HashSet<String>,
    affected_sessions: HashSet<String>,
    baka_sessions: HashSet<String>,
}

impl RemapIndex {
    fn new(baka_sessions: &HashSet<String>) -> Self {
        Self {
            sha_map: HashMap::new(),
            source_cut_changes: HashMap::new(),
            seen_sources: HashSet::new(),
            seen_inputs: HashSet::new(),
            seen_projections: HashSet::new(),
            affected_runs: HashSet::new(),
            affected_sessions: HashSet::new(),
            baka_sessions: baka_sessions.clone(),
        }
    }

    fn record(
        &mut self,
        c: &Connection,
        old_id: i64,
        old_sha: &str,
        new_blob: &ContentBlob,
    ) -> Result<(i64, String, u64), StoreError> {
        let (new_id, new_sha, new_bytes) = record_content_remap(c, old_id, old_sha, new_blob)?;
        if new_id != old_id {
            self.sha_map
                .insert(old_sha.to_owned(), (new_id, new_sha.clone(), new_bytes));
        }
        Ok((new_id, new_sha, new_bytes))
    }

    fn lookup(&self, old_sha: &str) -> Option<(String, u64)> {
        self.sha_map
            .get(old_sha)
            .map(|(_, sha, bytes)| (sha.clone(), *bytes))
    }

    fn lookup_full(&self, old_sha: &str) -> Option<(i64, String, u64)> {
        self.sha_map.get(old_sha).cloned()
    }
}

fn bytes_contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn bytes_might_contain_bot(bytes: &[u8]) -> bool {
    bytes
        .windows(3)
        .any(|w| w == b"bot" || w == b"Bot" || w == b"BOT")
}

fn bytes_contains_remapped_sha(
    bytes: &[u8],
    sha_map: &HashMap<String, (i64, String, u64)>,
) -> bool {
    if sha_map.is_empty() || bytes.len() < 71 {
        return false;
    }
    let mut i = 0;
    while i + 71 <= bytes.len() {
        if &bytes[i..i + 7] == b"sha256:" {
            if let Ok(s) = std::str::from_utf8(&bytes[i..i + 71])
                && sha_map.contains_key(s)
            {
                return true;
            }
            i += 7;
        } else {
            i += 1;
        }
    }
    false
}

fn migrate_structured_history_and_blobs(
    c: &Connection,
    baka_sessions: &HashSet<String>,
) -> Result<(), StoreError> {
    c.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS v115_content_map(
            old_id INTEGER PRIMARY KEY,
            new_id INTEGER NOT NULL,
            old_sha TEXT NOT NULL,
            new_sha TEXT NOT NULL,
            new_bytes INTEGER NOT NULL
         );
         CREATE TEMP TABLE IF NOT EXISTS v115_sha_map(
            old_sha TEXT PRIMARY KEY,
            new_id INTEGER NOT NULL,
            new_sha TEXT NOT NULL,
            new_bytes INTEGER NOT NULL
         );
         CREATE TEMP TABLE IF NOT EXISTS v115_archived_history_digests(
            namespace_id INTEGER NOT NULL,
            sequence INTEGER NOT NULL,
            digest TEXT NOT NULL,
            PRIMARY KEY(namespace_id, sequence)
         );
         DELETE FROM v115_content_map;
         DELETE FROM v115_sha_map;
         DELETE FROM v115_archived_history_digests;",
    )?;

    let mut index = RemapIndex::new(baka_sessions);
    // 1. Migrate RunSpecs + RunInputs (inline source_messages + MessageInput quotes).
    migrate_run_specs_and_inputs(c, &mut index)?;
    // 2. Migrate canonical queue events (PreparedRequest.source + PreparedRequest.spec.input),
    //    sync agent_queue_content_pins, and rebuild agent_queue_items (pending & consumed).
    migrate_queue_events_and_items(c, &mut index)?;
    // 3. Migrate frozen ExternalSteeringSpec descriptors, recompute aggregated MessageInput,
    //    sync agent_external_steering / pins, and update Consumed external steering queue events.
    migrate_external_steering(c, &mut index)?;
    // 4. Pre-scan RequestSpecs with non-empty steering so any non-Baka session that received a
    //    legacy bot_worker / bot/{seq} steering message joins the causal namespace pass.
    prescan_steering_request_specs(c, &mut index)?;
    // 5. Single forward causal pass per candidate namespace: migrates RequestSource cuts,
    //    RequestSpecs, CompactedContexts, Facts (including ExternalSteering Prepared),
    //    prefix_digest chain, and recall heads in order.
    migrate_namespaces_forward_causal(c, &mut index)?;
    // 6 & 7. Converge cold archives (typed traversal + hot agent_run_specs sync) and
    //        active snapshots/adoptions to a fixed point so canonical cuts, adopted
    //        manifests, and archived RunSpecs stay in lockstep in both directions.
    for round in 0..8 {
        let external_shas: ShaRemapMap = index
            .sha_map
            .iter()
            .map(|(k, (_, sha, bytes))| (k.clone(), (sha.clone(), *bytes)))
            .collect();
        let archive_batch = crate::cold_archive::migrate_archives_v115(c, &external_shas)?;
        if !archive_batch.desc_remaps.is_empty() {
            for (old_sha, (new_sha, new_bytes)) in archive_batch.desc_remaps {
                index
                    .sha_map
                    .entry(old_sha)
                    .or_insert((0, new_sha, new_bytes));
            }
            sync_consumed_external_steering_queue_events(c, &index)?;
        }
        if round > 0 && !archive_batch.changed_any {
            break;
        }
        let snapshots_changed = migrate_active_snapshots_and_adoptions(c, &mut index)?;
        if !snapshots_changed {
            break;
        }
    }
    // 8. Update recall/nav origin projections and history checkpoint tables.
    migrate_recall_and_nav_origins(c)?;
    migrate_history_checkpoints(c)?;

    c.execute_batch(
        "DROP TABLE IF EXISTS v115_content_map;
         DROP TABLE IF EXISTS v115_sha_map;
         DROP TABLE IF EXISTS v115_archived_history_digests;",
    )?;
    Ok(())
}

/// Migrates a standalone CAS \`RootSourceMessage\` blob if it contains legacy
/// \`bot_worker\` or \`bot/{seq}\` quote references. Returns \`Some((old_id, new_id))\`
/// whenever the blob is remapped (including cache hits on already-remapped blobs).
fn migrate_root_source_blob(
    c: &Connection,
    sha: &str,
    index: &mut RemapIndex,
) -> Result<Option<(i64, i64)>, StoreError> {
    if let Some((new_id, _, _)) = index.lookup_full(sha) {
        return Ok(content_id_by_sha(c, sha)?.map(|old_id| (old_id, new_id)));
    }
    if !index.seen_sources.insert(sha.to_owned()) {
        return Ok(None);
    }
    let Some(old_id) = content_id_by_sha(c, sha)? else {
        return Ok(None);
    };
    let bytes = read_content_bytes(c, old_id)?;
    if !bytes_might_contain_bot(&bytes) {
        return Ok(None);
    }
    let Ok(mut val) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(None);
    };
    if transform_root_source_message(&mut val) {
        let blob = ContentBlob::json(&val)?;
        let (new_id, _, _) = index.record(c, old_id, sha, &blob)?;
        return Ok(Some((old_id, new_id)));
    }
    Ok(None)
}

/// Migrates a CAS `RunInput` blob (inline `source_messages`, `content.quotes`,
/// and any remapped `ContentRef`). Shared by `agent_run_specs` and `agent_queue_events`
/// so consumed queue requests and admitted RunSpecs always land on the exact same
/// new `ContentRef`.
fn migrate_run_input_blob(
    c: &Connection,
    sha: &str,
    index: &mut RemapIndex,
) -> Result<Option<(i64, i64)>, StoreError> {
    if let Some((new_id, _, _)) = index.lookup_full(sha) {
        return Ok(content_id_by_sha(c, sha)?.map(|old_id| (old_id, new_id)));
    }
    if !index.seen_inputs.insert(sha.to_owned()) {
        return Ok(None);
    }
    let Some(old_id) = content_id_by_sha(c, sha)? else {
        return Ok(None);
    };
    let bytes = read_content_bytes(c, old_id)?;
    if !bytes_might_contain_bot(&bytes) && !bytes_contains_remapped_sha(&bytes, &index.sha_map) {
        return Ok(None);
    }
    let Ok(mut val) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(None);
    };
    if transform_run_input_json(&mut val, &mut |s| Ok(index.lookup(s)))? {
        let blob = ContentBlob::json(&val)?;
        let (new_id, _, _) = index.record(c, old_id, sha, &blob)?;
        return Ok(Some((old_id, new_id)));
    }
    Ok(None)
}

fn migrate_run_specs_and_inputs(c: &Connection, index: &mut RemapIndex) -> Result<(), StoreError> {
    let mut select = c.prepare(
        "SELECT rowid, run, session, spec_content_id FROM agent_run_specs
         WHERE rowid > ?1 ORDER BY rowid LIMIT 512",
    )?;
    let mut update =
        c.prepare("UPDATE agent_run_specs SET spec_content_id = ?1 WHERE rowid = ?2")?;

    let mut after = 0i64;
    loop {
        let batch: Vec<(i64, String, String, i64)> = select
            .query_map([after], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<Result<_, _>>()?;
        if batch.is_empty() {
            break;
        }
        for (rowid, run, session, spec_cid) in batch {
            after = rowid;
            let spec_bytes = read_content_bytes(c, spec_cid)?;
            let Ok(mut spec_val) = serde_json::from_slice::<Value>(&spec_bytes) else {
                continue;
            };

            let mut run_mutated = false;
            if let Some(input_sha) = spec_val
                .pointer("/input/digest")
                .and_then(Value::as_str)
                .map(str::to_owned)
                && let Some((old_cid, new_cid)) = migrate_run_input_blob(c, &input_sha, index)?
            {
                remap_pin_and_history_ref(c, &run, old_cid, new_cid)?;
                run_mutated = true;
            }

            let spec_changed =
                if run_mutated || bytes_contains_remapped_sha(&spec_bytes, &index.sha_map) {
                    remap_all_content_refs(&mut spec_val, &mut |sha| Ok(index.lookup(sha)))?
                } else {
                    false
                };
            if spec_changed {
                let Some(old_spec_sha) = content_sha_by_id(c, spec_cid)? else {
                    continue;
                };
                let blob = ContentBlob::json(&spec_val)?;
                let (new_spec_cid, _, _) = index.record(c, spec_cid, &old_spec_sha, &blob)?;
                update.execute(params![new_spec_cid, rowid])?;
                remap_pin_and_history_ref(c, &run, spec_cid, new_spec_cid)?;
                run_mutated = true;
            }
            if run_mutated {
                index.affected_runs.insert(run);
                index.affected_sessions.insert(session);
            }
        }
    }
    Ok(())
}

fn migrate_queue_events_and_items(
    c: &Connection,
    index: &mut RemapIndex,
) -> Result<(), StoreError> {
    let mut select = c.prepare(
        "SELECT e.rowid, e.session, e.body_content_id, b.content_sha256,
                maka_content_bytes(b.payload, b.encoding)
         FROM agent_queue_events e
         JOIN contents b ON b.id = e.body_content_id
         WHERE e.rowid > ?1
         ORDER BY e.rowid LIMIT 512",
    )?;
    let mut update_event =
        c.prepare("UPDATE agent_queue_events SET body_content_id = ?1 WHERE rowid = ?2")?;

    let mut rebuilt_sessions: BTreeSet<String> = BTreeSet::new();
    let mut after = 0i64;
    loop {
        let batch: Vec<(i64, String, i64, String, Vec<u8>)> = select
            .query_map([after], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<Result<_, _>>()?;
        if batch.is_empty() {
            break;
        }
        for (rowid, session, old_cid, old_sha, bytes) in batch {
            after = rowid;
            // Only QueueEdit::Enqueue / QueueEdit::Update carry a PreparedRequest object.
            if !bytes_contains_subslice(&bytes, br#""request":{"#) {
                continue;
            }
            let Ok(mut event) = serde_json::from_slice::<Value>(&bytes) else {
                continue;
            };
            let Some(req) = event.pointer_mut("/edit/request") else {
                continue;
            };
            let req_id = req
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if req_id.is_empty() {
                continue;
            }

            let mut req_touched = false;
            if let Some(src_sha) = req
                .pointer("/source/digest")
                .and_then(Value::as_str)
                .map(str::to_owned)
                && let Some((old_src_cid, new_src_cid)) =
                    migrate_root_source_blob(c, &src_sha, index)?
            {
                remap_queue_pin(c, &session, &req_id, old_src_cid, new_src_cid)?;
                req_touched = true;
            }
            if let Some(inp_sha) = req
                .pointer("/spec/input/digest")
                .and_then(Value::as_str)
                .map(str::to_owned)
                && let Some((old_inp_cid, new_inp_cid)) =
                    migrate_run_input_blob(c, &inp_sha, index)?
            {
                remap_queue_pin(c, &session, &req_id, old_inp_cid, new_inp_cid)?;
                req_touched = true;
            }

            let event_changed =
                if req_touched || bytes_contains_remapped_sha(&bytes, &index.sha_map) {
                    remap_all_content_refs(req, &mut |sha| Ok(index.lookup(sha)))?
                } else {
                    false
                };
            if event_changed {
                let blob = ContentBlob::json(&event)?;
                let (new_cid, _, _) = index.record(c, old_cid, &old_sha, &blob)?;
                update_event.execute(params![new_cid, rowid])?;
                rebuilt_sessions.insert(session.clone());
                index.affected_sessions.insert(session);
            }
        }
    }

    for session in rebuilt_sessions {
        crate::queue::rebuild_session(c, &session)?;
    }
    Ok(())
}

fn migrate_external_steering(c: &Connection, index: &mut RemapIndex) -> Result<(), StoreError> {
    let rows: Vec<(String, String, i64, String, i64)> = {
        let mut stmt = c.prepare(
            "SELECT e.run, e.steering, e.descriptor_content_id, r.session, r.spec_content_id
             FROM agent_external_steering e
             JOIN agent_run_specs r ON r.run = e.run
             ORDER BY e.rowid",
        )?;
        stmt.query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<Result<_, _>>()?
    };
    if rows.is_empty() {
        return Ok(());
    }

    let mut update_steering = c.prepare(
        "UPDATE agent_external_steering SET descriptor_content_id = ?1 WHERE run = ?2 AND steering = ?3",
    )?;
    let mut any_descriptor_remapped = false;

    for (run, steering, old_desc_cid, session, spec_cid) in rows {
        let desc_bytes = read_content_bytes(c, old_desc_cid)?;
        let Ok(mut spec) =
            serde_json::from_slice::<crate::external_steering::ExternalSteeringSpec>(&desc_bytes)
        else {
            continue;
        };

        let mut sources_changed = false;
        for src in &mut spec.sources {
            let old_src_sha = src.source.digest.clone();
            if let Some((old_src_cid, new_src_cid)) =
                migrate_root_source_blob(c, &old_src_sha, index)?
            {
                remap_pin_and_history_ref(c, &run, old_src_cid, new_src_cid)?;
            }
            if let Some((new_sha, new_bytes)) = index.lookup(&old_src_sha) {
                src.source = ContentRef {
                    digest: new_sha,
                    bytes: new_bytes,
                };
                sources_changed = true;
            }
        }
        if !sources_changed {
            continue;
        }

        let run_spec_bytes = read_content_bytes(c, spec_cid)?;
        let run_spec: maka_agent_facts::durable::RunSpec = serde_json::from_slice(&run_spec_bytes)?;

        // Recompute aggregated MessageInput using the exact production attribution rule
        // checked by external_steering::sql::read_spec.
        let mut source_inputs = Vec::with_capacity(spec.sources.len());
        for src in &spec.sources {
            let src_cid = content_id_by_sha(c, &src.source.digest)?
                .ok_or_else(|| invalid("missing migrated external steering source blob"))?;
            let src_bytes = read_content_bytes(c, src_cid)?;
            let original: maka_agent_facts::message::RootSourceMessage =
                serde_json::from_slice(&src_bytes)?;
            original.validate().map_err(invalid)?;
            source_inputs.push(original.into_attributed_input(run_spec.language));
        }
        let aggregated = maka_agent_facts::message::aggregate(source_inputs.iter());
        let new_input_blob = ContentBlob::json(&aggregated)?;
        let old_input_sha = spec.input.digest.clone();
        if let Some(old_input_cid) = content_id_by_sha(c, &old_input_sha)? {
            let (new_input_cid, new_input_sha, new_input_bytes) =
                index.record(c, old_input_cid, &old_input_sha, &new_input_blob)?;
            remap_pin_and_history_ref(c, &run, old_input_cid, new_input_cid)?;
            spec.input = ContentRef {
                digest: new_input_sha,
                bytes: new_input_bytes,
            };
        } else {
            let new_input_cid = new_input_blob.store(c)?;
            c.prepare_cached(
                "INSERT OR IGNORE INTO agent_content_pins(run, content_id) VALUES (?1, ?2)",
            )?
            .execute(params![&run, new_input_cid])?;
            spec.input = new_input_blob.reference().clone();
        }

        let Some(old_desc_sha) = content_sha_by_id(c, old_desc_cid)? else {
            continue;
        };
        let new_desc_blob = ContentBlob::json(&spec)?;
        let (new_desc_cid, _, _) = index.record(c, old_desc_cid, &old_desc_sha, &new_desc_blob)?;
        if new_desc_cid != old_desc_cid {
            update_steering.execute(params![new_desc_cid, &run, &steering])?;
            remap_pin_and_history_ref(c, &run, old_desc_cid, new_desc_cid)?;
            any_descriptor_remapped = true;
        }
        index.affected_runs.insert(run);
        index.affected_sessions.insert(session);
    }

    if any_descriptor_remapped {
        sync_consumed_external_steering_queue_events(c, index)?;
    }
    Ok(())
}

fn sync_consumed_external_steering_queue_events(
    c: &Connection,
    index: &RemapIndex,
) -> Result<(), StoreError> {
    if index.sha_map.is_empty() {
        return Ok(());
    }
    let mut select = c.prepare(
        "SELECT e.rowid, e.session, e.body_content_id, b.content_sha256,
                maka_content_bytes(b.payload, b.encoding)
         FROM agent_queue_events e
         JOIN contents b ON b.id = e.body_content_id
         WHERE e.rowid > ?1
         ORDER BY e.rowid LIMIT 512",
    )?;
    let mut update_event =
        c.prepare("UPDATE agent_queue_events SET body_content_id = ?1 WHERE rowid = ?2")?;
    let mut rebuilt_sessions: BTreeSet<String> = BTreeSet::new();
    let mut after = 0i64;
    loop {
        let batch: Vec<(i64, String, i64, String, Vec<u8>)> = select
            .query_map([after], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<Result<_, _>>()?;
        if batch.is_empty() {
            break;
        }
        for (rowid, session, old_cid, old_sha, bytes) in batch {
            after = rowid;
            if !bytes_contains_subslice(&bytes, br#""descriptor":{"#)
                || !bytes_contains_remapped_sha(&bytes, &index.sha_map)
            {
                continue;
            }
            let Ok(mut event) = serde_json::from_slice::<Value>(&bytes) else {
                continue;
            };
            if event.get("kind").and_then(Value::as_str) != Some("consumed") {
                continue;
            }
            if remap_all_content_refs(&mut event, &mut |sha| Ok(index.lookup(sha)))? {
                let blob = ContentBlob::json(&event)?;
                let (new_cid, _, _) = record_content_remap(c, old_cid, &old_sha, &blob)?;
                update_event.execute(params![new_cid, rowid])?;
                rebuilt_sessions.insert(session);
            }
        }
    }
    for session in rebuilt_sessions {
        crate::queue::rebuild_session(c, &session)?;
    }
    Ok(())
}

fn prescan_steering_request_specs(
    c: &Connection,
    index: &mut RemapIndex,
) -> Result<(), StoreError> {
    let mut select = c.prepare(
        "SELECT rs.rowid, rs.run, r.session, rs.content_id
         FROM agent_request_specs rs
         JOIN agent_run_specs r ON r.run = rs.run
         WHERE rs.rowid > ?1
         ORDER BY rs.rowid LIMIT 512",
    )?;

    let mut after = 0i64;
    loop {
        let batch: Vec<(i64, String, String, i64)> = select
            .query_map([after], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<Result<_, _>>()?;
        if batch.is_empty() {
            break;
        }
        for (rowid, run, session, req_cid) in batch {
            after = rowid;
            let bytes = read_content_bytes(c, req_cid)?;
            if !bytes_contains_subslice(&bytes, br#""steering":[{"#) {
                continue;
            }
            let Ok(req_val) = serde_json::from_slice::<Value>(&bytes) else {
                continue;
            };
            if let Some(Value::Array(steering)) = req_val.get("steering") {
                for s in steering {
                    if let Some(s_sha) = s.get("digest").and_then(Value::as_str)
                        && let Some((old_cid, new_cid)) = migrate_root_source_blob(c, s_sha, index)?
                    {
                        remap_pin_and_history_ref(c, &run, old_cid, new_cid)?;
                        index.affected_runs.insert(run.clone());
                        index.affected_sessions.insert(session.clone());
                    }
                }
            }
        }
    }
    Ok(())
}

/// Processes every candidate namespace in strictly ascending \`sequence\` order so
/// that whenever an earlier Run's fact changes \`prefix_digest\`, every subsequent
/// \`step_prepared\` / \`proactive_summary_prepared\` \`RequestSource\` (\`cut\` &
/// \`current\`), \`RequestSpec\` (\`sourceCapture\`, \`sourceDigest\`,
/// \`effectiveSourceDigest\`, \`projection\`, \`steering\`), and \`context_compacted\`
/// \`CompactedContext\` (\`sourceCapture\`, \`checkpoint.source_digest\`) is updated
/// consistently in a single causal pass before advancing the prefix chain.
fn migrate_namespaces_forward_causal(
    c: &Connection,
    index: &mut RemapIndex,
) -> Result<(), StoreError> {
    let mut candidate_sessions: BTreeSet<String> = BTreeSet::new();
    candidate_sessions.extend(index.baka_sessions.iter().cloned());
    candidate_sessions.extend(index.affected_sessions.iter().cloned());
    migrate_namespaces_forward_causal_for_sessions(c, index, &candidate_sessions)
}

fn migrate_namespaces_forward_causal_for_sessions(
    c: &Connection,
    index: &mut RemapIndex,
    candidate_sessions: &BTreeSet<String>,
) -> Result<(), StoreError> {
    if candidate_sessions.is_empty() {
        return Ok(());
    }

    let mut namespaces: Vec<(i64, String, String)> = Vec::new();
    {
        let mut find_ns = c.prepare(
            "SELECT id, owner, session FROM agent_namespaces WHERE session = ?1 ORDER BY id",
        )?;
        for session in candidate_sessions {
            let rows = find_ns
                .query_map([session], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            namespaces.extend(rows);
        }
    }
    namespaces.sort_by_key(|(id, _, _)| *id);
    namespaces.dedup_by_key(|(id, _, _)| *id);

    let mut seq_cursor = c.prepare(
        "SELECT h.sequence, h.prefix_digest, h.run, h.kind, f.body_content_id, b.content_sha256
         FROM agent_session_history h
         JOIN agent_facts f ON f.sequence = h.sequence
         JOIN contents b ON b.id = f.body_content_id
         WHERE h.namespace_id = ?1 AND h.sequence > ?2
         ORDER BY h.sequence LIMIT 512",
    )?;
    let mut update_fact =
        c.prepare("UPDATE agent_facts SET body_content_id = ?1 WHERE sequence = ?2")?;
    let mut update_req_spec_by_step =
        c.prepare("UPDATE agent_request_specs SET content_id = ?1 WHERE step = ?2")?;
    let mut update_req_spec_by_run = c.prepare(
        "UPDATE agent_request_specs SET content_id = ?1 WHERE run = ?2 AND content_id = ?3",
    )?;
    let mut update_hist = c.prepare(
        "UPDATE agent_session_history SET prefix_digest = ?1
         WHERE namespace_id = ?2 AND sequence = ?3",
    )?;
    let mut get_recall_head =
        c.prepare("SELECT sequence FROM agent_recall_heads WHERE owner = ?1 AND session = ?2")?;
    let mut get_hist_digest = c.prepare(
        "SELECT prefix_digest FROM agent_session_history
         WHERE namespace_id = ?1 AND sequence = ?2",
    )?;
    let mut update_recall_head =
        c.prepare("UPDATE agent_recall_heads SET digest = ?1 WHERE owner = ?2 AND session = ?3")?;

    for (ns_id, owner_json, session) in namespaces {
        let owner: RunOwner = serde_json::from_str(&owner_json)?;
        let mut prefix = seed_prefix_digest(&owner, &session)?;
        let mut prefix_dirty = false;
        let mut prefix_by_seq: HashMap<u64, String> = HashMap::new();
        let mut after_seq = 0i64;

        loop {
            let batch: Vec<(i64, Vec<u8>, String, String, i64, String)> = seq_cursor
                .query_map(params![ns_id, after_seq], |r| {
                    Ok((
                        r.get(0)?,
                        decode_prefix_digest(r.get_ref(1)?)?.into_bytes(),
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                })?
                .collect::<Result<_, _>>()?;
            if batch.is_empty() {
                break;
            }

            for (seq, old_prefix_utf8, run, kind, fact_cid, orig_fact_sha) in batch {
                after_seq = seq;
                let mut final_fact_sha = orig_fact_sha.clone();
                let should_inspect = matches!(
                    kind.as_str(),
                    "run_admitted"
                        | "step_prepared"
                        | "proactive_summary_prepared"
                        | "context_compacted"
                        | "external_steering"
                        | "host_tool_result_recorded"
                        | "tool_original_bound"
                        | "operation_observed"
                        | "local_tool_returned"
                        | "tool_result_accepted"
                        | "blocker_resolved"
                );

                if should_inspect {
                    let fact_bytes = read_content_bytes(c, fact_cid)?;
                    let needs_parse = matches!(
                        kind.as_str(),
                        "step_prepared" | "proactive_summary_prepared" | "context_compacted"
                    ) || bytes_might_contain_bot(&fact_bytes)
                        || bytes_contains_remapped_sha(&fact_bytes, &index.sha_map);

                    if needs_parse
                        && let Ok(mut fact_val) = serde_json::from_slice::<Value>(&fact_bytes)
                    {
                        match kind.as_str() {
                            "step_prepared" | "proactive_summary_prepared" => {
                                if let Some(req_sha) = fact_val
                                    .pointer("/fact/request/digest")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                                {
                                    migrate_step_request_spec_causal(
                                        c,
                                        &owner_json,
                                        &session,
                                        &run,
                                        &req_sha,
                                        prefix_dirty,
                                        &prefix_by_seq,
                                        index,
                                        &mut update_req_spec_by_step,
                                        &mut update_req_spec_by_run,
                                    )?;
                                }
                            }
                            "context_compacted" => {
                                if (prefix_dirty || !index.source_cut_changes.is_empty())
                                    && let Some(cc_sha) = fact_val
                                        .pointer("/fact/baseline/digest")
                                        .and_then(Value::as_str)
                                        .map(str::to_owned)
                                {
                                    migrate_compacted_context_causal(c, &run, &cc_sha, index)?;
                                }
                            }
                            "external_steering" => {
                                for ptr in
                                    ["/fact/event/descriptor/digest", "/fact/event/source/digest"]
                                {
                                    if let Some(src_sha) = fact_val
                                        .pointer(ptr)
                                        .and_then(Value::as_str)
                                        .map(str::to_owned)
                                        && let Some((old_cid, new_cid)) =
                                            migrate_root_source_blob(c, &src_sha, index)?
                                    {
                                        remap_pin_and_history_ref(c, &run, old_cid, new_cid)?;
                                    }
                                }
                            }
                            _ => {}
                        }

                        if transform_fact_record_json(&mut fact_val, &mut |s| Ok(index.lookup(s)))?
                        {
                            let blob = ContentBlob::json(&fact_val)?;
                            let (new_fact_cid, new_fact_sha, _) =
                                index.record(c, fact_cid, &orig_fact_sha, &blob)?;
                            update_fact.execute(params![new_fact_cid, seq])?;
                            remap_pin_and_history_ref(c, &run, fact_cid, new_fact_cid)?;
                            final_fact_sha = new_fact_sha;
                            prefix_dirty = true;
                        }
                    }
                }

                if prefix_dirty {
                    prefix = chain_prefix_digest(&prefix, seq as u64, &final_fact_sha)?;
                    let encoded = encode_prefix_digest(&prefix)?;
                    update_hist.execute(params![&encoded[..], ns_id, seq])?;
                    prefix_by_seq.insert(seq as u64, prefix.clone());
                } else {
                    prefix = String::from_utf8(old_prefix_utf8)
                        .map_err(|e| invalid(format!("invalid decoded prefix digest utf8: {e}")))?;
                }
            }
        }

        if prefix_dirty
            && let Some(head_seq) = get_recall_head
                .query_row(params![&owner_json, &session], |r| r.get::<_, i64>(0))
                .optional()?
            && let Some(new_digest) = get_hist_digest
                .query_row(params![ns_id, head_seq], |r| {
                    decode_prefix_digest(r.get_ref(0)?)
                })
                .optional()?
        {
            update_recall_head.execute(params![&new_digest, &owner_json, &session])?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn migrate_step_request_spec_causal(
    c: &Connection,
    ns_owner_json: &str,
    ns_session: &str,
    run: &str,
    req_sha: &str,
    prefix_dirty: bool,
    prefix_by_seq: &HashMap<u64, String>,
    index: &mut RemapIndex,
    update_req_spec_by_step: &mut rusqlite::Statement<'_>,
    update_req_spec_by_run: &mut rusqlite::Statement<'_>,
) -> Result<(), StoreError> {
    if let Some((new_req_cid, _, _)) = index.lookup_full(req_sha) {
        if let Some(old_req_cid) = content_id_by_sha(c, req_sha)? {
            remap_pin_and_history_ref(c, run, old_req_cid, new_req_cid)?;
            update_req_spec_by_run.execute(params![new_req_cid, run, old_req_cid])?;
        }
        return Ok(());
    }
    let Some(req_cid) = content_id_by_sha(c, req_sha)? else {
        return Ok(());
    };
    let req_bytes = read_content_bytes(c, req_cid)?;
    let Ok(mut req_val) = serde_json::from_slice::<Value>(&req_bytes) else {
        return Ok(());
    };

    // 1. Migrate steering RootSourceMessage blobs.
    if let Some(Value::Array(steering)) = req_val.get("steering") {
        let shas: Vec<String> = steering
            .iter()
            .filter_map(|s| s.get("digest").and_then(Value::as_str).map(str::to_owned))
            .collect();
        for s_sha in shas {
            if let Some((old_cid, new_cid)) = migrate_root_source_blob(c, &s_sha, index)? {
                remap_pin_and_history_ref(c, run, old_cid, new_cid)?;
            }
        }
    }

    // 2. Migrate RequestSource (sourceCapture) when prefix changed or already remapped.
    let mut cut_change: Option<SourceCutChange> = None;
    if let Some(src_sha) = req_val
        .pointer("/sourceCapture/digest")
        .and_then(Value::as_str)
        .map(str::to_owned)
    {
        if let Some(existing) = index.source_cut_changes.get(&src_sha).cloned() {
            if let Some((new_src_cid, _, _)) = index.lookup_full(&src_sha)
                && let Some(old_src_cid) = content_id_by_sha(c, &src_sha)?
            {
                remap_pin_and_history_ref(c, run, old_src_cid, new_src_cid)?;
            }
            cut_change = Some(existing);
        } else if prefix_dirty && let Some(old_src_cid) = content_id_by_sha(c, &src_sha)? {
            let src_bytes = read_content_bytes(c, old_src_cid)?;
            if let Ok(mut src_val) = serde_json::from_slice::<Value>(&src_bytes)
                && let Some(chg) = transform_request_source_json(
                    &mut src_val,
                    |cut_owner, cut_session, cut_seq| {
                        if cut_owner == ns_owner_json
                            && cut_session == ns_session
                            && let Some(d) = prefix_by_seq.get(&cut_seq)
                        {
                            return Ok(Some(d.clone()));
                        }
                        lookup_history_digest(c, cut_owner, cut_session, cut_seq)
                    },
                )?
            {
                let blob = ContentBlob::json(&src_val)?;
                let (new_src_cid, new_src_sha, _) =
                    index.record(c, old_src_cid, &src_sha, &blob)?;
                remap_pin_and_history_ref(c, run, old_src_cid, new_src_cid)?;
                index.source_cut_changes.insert(src_sha, chg.clone());
                index.source_cut_changes.insert(new_src_sha, chg.clone());
                cut_change = Some(chg);
            }
        }
    }

    // 3. Migrate projection blob (botOpenChoicesDigest or remapped refs).
    if let Some(proj_sha) = req_val
        .pointer("/projection/digest")
        .and_then(Value::as_str)
        .map(str::to_owned)
    {
        if let Some((new_proj_cid, _, _)) = index.lookup_full(&proj_sha) {
            if let Some(old_proj_cid) = content_id_by_sha(c, &proj_sha)? {
                remap_pin_and_history_ref(c, run, old_proj_cid, new_proj_cid)?;
            }
        } else if index.seen_projections.insert(proj_sha.clone())
            && let Some(proj_cid) = content_id_by_sha(c, &proj_sha)?
        {
            let proj_bytes = read_content_bytes(c, proj_cid)?;
            if (bytes_contains_subslice(&proj_bytes, b"botOpenChoicesDigest")
                || bytes_contains_remapped_sha(&proj_bytes, &index.sha_map))
                && let Ok(mut proj_val) = serde_json::from_slice::<Value>(&proj_bytes)
                && transform_projection_json(&mut proj_val, &mut |sha| Ok(index.lookup(sha)))?
            {
                let blob = ContentBlob::json(&proj_val)?;
                let (new_proj_cid, _, _) = index.record(c, proj_cid, &proj_sha, &blob)?;
                remap_pin_and_history_ref(c, run, proj_cid, new_proj_cid)?;
            }
        }
    }

    // 4. Rewrite RequestSpec if any ref or cut digest changed.
    if transform_request_spec_json(&mut req_val, cut_change.as_ref(), &mut |s| {
        Ok(index.lookup(s))
    })? {
        let blob = ContentBlob::json(&req_val)?;
        let (new_req_cid, _, _) = index.record(c, req_cid, req_sha, &blob)?;
        if let Some(step_str) = req_val.get("step").and_then(Value::as_str) {
            update_req_spec_by_step.execute(params![new_req_cid, step_str])?;
        } else {
            update_req_spec_by_run.execute(params![new_req_cid, run, req_cid])?;
        }
        remap_pin_and_history_ref(c, run, req_cid, new_req_cid)?;
    }
    Ok(())
}

fn migrate_compacted_context_causal(
    c: &Connection,
    run: &str,
    cc_sha: &str,
    index: &mut RemapIndex,
) -> Result<(), StoreError> {
    if let Some((new_cc_cid, _, _)) = index.lookup_full(cc_sha) {
        if let Some(old_cc_cid) = content_id_by_sha(c, cc_sha)? {
            remap_pin_and_history_ref(c, run, old_cc_cid, new_cc_cid)?;
        }
        return Ok(());
    }
    let Some(cc_cid) = content_id_by_sha(c, cc_sha)? else {
        return Ok(());
    };
    let cc_bytes = read_content_bytes(c, cc_cid)?;
    let Ok(mut cc_val) = serde_json::from_slice::<Value>(&cc_bytes) else {
        return Ok(());
    };
    let cut_change = cc_val
        .pointer("/sourceCapture/digest")
        .and_then(Value::as_str)
        .and_then(|src_sha| {
            let chg = index.source_cut_changes.get(src_sha).cloned();
            if let Some((new_src_cid, _, _)) = index.lookup_full(src_sha)
                && let Ok(Some(old_src_cid)) = content_id_by_sha(c, src_sha)
            {
                let _ = remap_pin_and_history_ref(c, run, old_src_cid, new_src_cid);
            }
            chg
        });
    if transform_compacted_context_json(&mut cc_val, cut_change.as_ref(), &mut |s| {
        Ok(index.lookup(s))
    })? {
        let blob = ContentBlob::json(&cc_val)?;
        let (new_cc_cid, _, _) = index.record(c, cc_cid, cc_sha, &blob)?;
        remap_pin_and_history_ref(c, run, cc_cid, new_cc_cid)?;
    }
    Ok(())
}

fn migrate_recall_and_nav_origins(c: &Connection) -> Result<(), StoreError> {
    for table in [
        "agent_recall_messages",
        "agent_history_snapshot_nav_documents",
    ] {
        let mut select = c.prepare(&format!(
            r#"SELECT rowid, origin_json FROM {table}
             WHERE rowid > ?1 AND origin_json IS NOT NULL AND instr(origin_json, '"bot_worker"') > 0
             ORDER BY rowid LIMIT 1000"#
        ))?;
        let mut update = c.prepare(&format!(
            "UPDATE {table} SET origin_json = ?1 WHERE rowid = ?2"
        ))?;
        let mut after = 0i64;
        loop {
            let batch: Vec<(i64, String)> = select
                .query_map([after], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            if batch.is_empty() {
                break;
            }
            for (rowid, raw) in batch {
                after = rowid;
                let mut val: Value = serde_json::from_str(&raw)?;
                if transform_message_origin(&mut val) {
                    update.execute(params![serde_json::to_string(&val)?, rowid])?;
                }
            }
        }
    }
    Ok(())
}

fn lookup_history_digest(
    c: &Connection,
    owner_json: &str,
    session: &str,
    through_sequence: u64,
) -> Result<Option<String>, StoreError> {
    let Some(ns_id) = crate::namespace::find_id(c, owner_json, session)? else {
        return Ok(None);
    };
    if let Some(d) = c
        .prepare_cached(
            "SELECT prefix_digest FROM agent_session_history
             WHERE namespace_id = ?1 AND sequence = ?2",
        )?
        .query_row(params![ns_id, through_sequence as i64], |r| {
            decode_prefix_digest(r.get_ref(0)?)
        })
        .optional()?
    {
        return Ok(Some(d));
    }
    if let Some(d) = c
        .prepare_cached(
            "SELECT digest FROM v115_archived_history_digests
             WHERE namespace_id = ?1 AND sequence = ?2",
        )?
        .query_row(params![ns_id, through_sequence as i64], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
    {
        return Ok(Some(d));
    }
    Ok(c.prepare_cached(
        "SELECT tail_prefix_digest FROM agent_session_archives
         WHERE namespace_id = ?1 AND tail_sequence = ?2",
    )?
    .query_row(params![ns_id, through_sequence as i64], |r| {
        decode_prefix_digest(r.get_ref(0)?)
    })
    .optional()?)
}

fn transform_snapshot_entry_json(c: &Connection, val: &mut Value) -> Result<bool, StoreError> {
    let mut changed = remap_all_content_refs(val, &mut |sha| lookup_remapped_sha(c, sha))?;
    if let Some(origin) = val.pointer_mut("/row/origin") {
        changed |= transform_message_origin(origin);
    }
    Ok(changed)
}

fn migrate_snapshot_owned_blobs(
    c: &Connection,
    snapshot_id: &str,
    index: &mut RemapIndex,
) -> Result<(), StoreError> {
    let entries: Vec<String> = {
        let mut stmt = c.prepare(
            "SELECT entry_json FROM agent_history_snapshot_entries
             WHERE snapshot = ?1 AND kind IN ('source', 'run', 'fact')
             ORDER BY ordinal",
        )?;
        stmt.query_map([snapshot_id], |r| r.get(0))?
            .collect::<Result<_, _>>()?
    };

    // Pass 1: snapshot-owned RootSourceMessage blobs (kind = "source").
    for raw in &entries {
        let Ok(val) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        if val.get("kind").and_then(Value::as_str) == Some("source")
            && let Some(src_sha) = val.pointer("/source/digest").and_then(Value::as_str)
        {
            let _ = migrate_root_source_blob(c, src_sha, index)?;
        }
    }

    // Pass 2: snapshot-owned RunSpec + RunInput blobs (kind = "run").
    for raw in &entries {
        let Ok(val) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        if val.get("kind").and_then(Value::as_str) != Some("run") {
            continue;
        }
        let Some(spec_sha) = val.pointer("/spec/digest").and_then(Value::as_str) else {
            continue;
        };
        if index.lookup(spec_sha).is_some() {
            continue;
        }
        let Some(old_spec_cid) = content_id_by_sha(c, spec_sha)? else {
            continue;
        };
        let spec_bytes = read_content_bytes(c, old_spec_cid)?;
        let Ok(mut spec_val) = serde_json::from_slice::<Value>(&spec_bytes) else {
            continue;
        };
        if let Some(input_sha) = spec_val
            .pointer("/input/digest")
            .and_then(Value::as_str)
            .map(str::to_owned)
        {
            index.seen_inputs.remove(&input_sha);
            let _ = migrate_run_input_blob(c, &input_sha, index)?;
        }
        if remap_all_content_refs(&mut spec_val, &mut |s| Ok(index.lookup(s)))? {
            let blob = ContentBlob::json(&spec_val)?;
            let _ = index.record(c, old_spec_cid, spec_sha, &blob)?;
        }
    }

    // Pass 3: snapshot-owned Fact blobs referencing remapped CAS blobs (kind = "fact" or Run.admission).
    for raw in &entries {
        let Ok(val) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        let body_sha = match val.get("kind").and_then(Value::as_str) {
            Some("fact") => val.pointer("/body/digest").and_then(Value::as_str),
            Some("run") => val.pointer("/admission/digest").and_then(Value::as_str),
            _ => None,
        };
        let Some(body_sha) = body_sha else {
            continue;
        };
        if index.lookup(body_sha).is_some() {
            continue;
        }
        let Some(old_fact_cid) = content_id_by_sha(c, body_sha)? else {
            continue;
        };
        let fact_bytes = read_content_bytes(c, old_fact_cid)?;
        if !bytes_contains_remapped_sha(&fact_bytes, &index.sha_map) {
            continue;
        }
        let Ok(mut fact_val) = serde_json::from_slice::<Value>(&fact_bytes) else {
            continue;
        };
        if transform_fact_record_json(&mut fact_val, &mut |s| Ok(index.lookup(s)))? {
            let blob = ContentBlob::json(&fact_val)?;
            let _ = index.record(c, old_fact_cid, body_sha, &blob)?;
        }
    }

    Ok(())
}

fn migrate_snapshot_adopting_runs(
    c: &Connection,
    index: &mut RemapIndex,
) -> Result<BTreeSet<String>, StoreError> {
    let adopting: Vec<(i64, String, String, i64)> = {
        let mut stmt = c.prepare(
            "SELECT DISTINCT r.rowid, r.run, r.session, r.spec_content_id
             FROM agent_history_snapshot_adoptions a
             JOIN agent_run_specs r ON r.run = a.run
             ORDER BY r.rowid",
        )?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<Result<_, _>>()?
    };
    if adopting.is_empty() {
        return Ok(BTreeSet::new());
    }

    let mut update_spec =
        c.prepare("UPDATE agent_run_specs SET spec_content_id = ?1 WHERE rowid = ?2")?;
    let mut newly_affected = BTreeSet::new();

    for (rowid, run, session, spec_cid) in adopting {
        let spec_bytes = read_content_bytes(c, spec_cid)?;
        let Ok(mut spec_val) = serde_json::from_slice::<Value>(&spec_bytes) else {
            continue;
        };
        let mut run_mutated = false;

        // Re-check RunInput::HistorySource.source against newly remapped snapshot manifests.
        if let Some(input_sha) = spec_val
            .pointer("/input/digest")
            .and_then(Value::as_str)
            .map(str::to_owned)
        {
            index.seen_inputs.remove(&input_sha);
            if let Some((old_inp_cid, new_inp_cid)) = migrate_run_input_blob(c, &input_sha, index)?
            {
                remap_pin_and_history_ref(c, &run, old_inp_cid, new_inp_cid)?;
                run_mutated = true;
            }
        }

        // Also update RunSpec.origin.source (Imported / Forked) and RunSpec.input.
        if let Some(orig_sha) = spec_val
            .pointer("/origin/source/digest")
            .and_then(Value::as_str)
            .map(str::to_owned)
            && let Some((new_manifest_cid, _, _)) = index.lookup_full(&orig_sha)
            && let Some(old_manifest_cid) = content_id_by_sha(c, &orig_sha)?
        {
            remap_pin_and_history_ref(c, &run, old_manifest_cid, new_manifest_cid)?;
        }

        if remap_all_content_refs(&mut spec_val, &mut |s| Ok(index.lookup(s)))? {
            let Some(old_spec_sha) = content_sha_by_id(c, spec_cid)? else {
                continue;
            };
            let blob = ContentBlob::json(&spec_val)?;
            let (new_spec_cid, _, _) = index.record(c, spec_cid, &old_spec_sha, &blob)?;
            update_spec.execute(params![new_spec_cid, rowid])?;
            remap_pin_and_history_ref(c, &run, spec_cid, new_spec_cid)?;
            run_mutated = true;
        }

        if run_mutated {
            index.affected_runs.insert(run);
            index.affected_sessions.insert(session.clone());
            newly_affected.insert(session);
        }
    }

    Ok(newly_affected)
}

fn migrate_active_snapshots_and_adoptions(
    c: &Connection,
    index: &mut RemapIndex,
) -> Result<bool, StoreError> {
    let mut ever_changed = false;

    for _round in 0..16 {
        let mut round_changed = false;
        let mut round_manifest_changed = false;

        let snaps: Vec<(i64, String, String, String, i64)> = {
            let mut stmt = c.prepare(
                "SELECT rowid, snapshot, owner, session, manifest_content_id
                 FROM agent_history_snapshots
                 ORDER BY rowid",
            )?;
            stmt.query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<Result<_, _>>()?
        };

        for (rowid, snapshot_id, owner_json, session, old_manifest_cid) in snaps {
            migrate_snapshot_owned_blobs(c, &snapshot_id, index)?;

            let manifest_bytes = read_content_bytes(c, old_manifest_cid)?;
            let Ok(mut manifest) = serde_json::from_slice::<Value>(&manifest_bytes) else {
                continue;
            };
            let mut manifest_changed = false;

            // Continuation::Unavailable { reason: "bot" } -> "baka"
            if manifest
                .pointer("/continuation/kind")
                .and_then(Value::as_str)
                == Some("unavailable")
                && manifest
                    .pointer("/continuation/reason")
                    .and_then(Value::as_str)
                    == Some("bot")
            {
                manifest["continuation"]["reason"] = Value::String("baka".to_owned());
                manifest_changed = true;
            }

            // Canonical cut digest update if namespace history prefix_digest changed
            if manifest.pointer("/origin/kind").and_then(Value::as_str) == Some("canonical")
                && let Some(through_seq) = manifest
                    .pointer("/origin/cut/throughSequence")
                    .and_then(Value::as_u64)
                && let Some(new_digest) =
                    lookup_history_digest(c, &owner_json, &session, through_seq)?
                && manifest
                    .pointer("/origin/cut/digest")
                    .and_then(Value::as_str)
                    != Some(new_digest.as_str())
            {
                manifest["origin"]["cut"]["digest"] = Value::String(new_digest);
                manifest_changed = true;
            }

            // Walk inventory pages ordered oldest -> newest (first_ordinal ASC)
            let pages: Vec<(i64, i64)> = {
                let mut stmt = c.prepare(
                    "SELECT first_ordinal, content_id FROM agent_history_snapshot_inventory_pages
                     WHERE snapshot = ?1 ORDER BY first_ordinal ASC",
                )?;
                stmt.query_map([&snapshot_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<Result<_, _>>()?
            };
            let mut prev_page_ref: Option<ContentRef> = None;
            let mut prev_changed = false;
            for (first_ordinal, old_page_cid) in pages {
                let page_bytes = read_content_bytes(c, old_page_cid)?;
                let Ok(mut page_val) = serde_json::from_slice::<Value>(&page_bytes) else {
                    prev_page_ref = None;
                    prev_changed = false;
                    continue;
                };
                let mut page_changed = false;
                if prev_changed && let Some(prev_ref) = &prev_page_ref {
                    page_val["previous"] = serde_json::to_value(prev_ref)?;
                    page_changed = true;
                }
                if let Some(Value::Array(entries)) = page_val.get_mut("entries") {
                    for entry in entries {
                        page_changed |= transform_snapshot_entry_json(c, entry)?;
                    }
                }
                if page_changed {
                    let blob = ContentBlob::json(&page_val)?;
                    let new_page_cid = blob.store(c)?;
                    let new_ref = blob.reference().clone();
                    if new_page_cid != old_page_cid {
                        c.execute(
                            "UPDATE agent_history_snapshot_inventory_pages
                             SET content_id = ?1 WHERE snapshot = ?2 AND first_ordinal = ?3",
                            params![new_page_cid, &snapshot_id, first_ordinal],
                        )?;
                        c.execute(
                            "INSERT OR IGNORE INTO agent_history_snapshot_pins(snapshot, content_id) VALUES (?1, ?2)",
                            params![&snapshot_id, new_page_cid],
                        )?;
                        c.execute(
                            "DELETE FROM agent_history_snapshot_pins WHERE snapshot = ?1 AND content_id = ?2",
                            params![&snapshot_id, old_page_cid],
                        )?;
                        c.execute(
                            "INSERT OR IGNORE INTO pending_content_releases(content_id) VALUES (?1)",
                            [old_page_cid],
                        )?;
                        round_changed = true;
                    }
                    prev_page_ref = Some(new_ref);
                    prev_changed = true;
                } else {
                    prev_page_ref = None;
                    prev_changed = false;
                }
            }
            if prev_changed && let Some(head_ref) = prev_page_ref {
                manifest["inventory"] = serde_json::to_value(head_ref)?;
                manifest_changed = true;
            }

            if manifest_changed
                && let Some(old_manifest_sha) = content_sha_by_id(c, old_manifest_cid)?
            {
                let blob = ContentBlob::json(&manifest)?;
                let (new_manifest_cid, _, _) =
                    index.record(c, old_manifest_cid, &old_manifest_sha, &blob)?;
                if new_manifest_cid != old_manifest_cid {
                    c.execute(
                        "UPDATE agent_history_snapshots SET manifest_content_id = ?1 WHERE rowid = ?2",
                        params![new_manifest_cid, rowid],
                    )?;
                    c.execute(
                        "UPDATE agent_history_snapshot_imports SET manifest_content_id = ?1
                         WHERE snapshot = ?2 AND manifest_content_id = ?3",
                        params![new_manifest_cid, &snapshot_id, old_manifest_cid],
                    )?;
                    round_changed = true;
                    round_manifest_changed = true;
                }
            }

            // Update agent_history_snapshot_entries for this snapshot
            let entries: Vec<(i64, String)> = {
                let mut entry_stmt = c.prepare(
                    "SELECT ordinal, entry_json FROM agent_history_snapshot_entries
                     WHERE snapshot = ?1 ORDER BY ordinal",
                )?;
                entry_stmt
                    .query_map([&snapshot_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<Result<_, _>>()?
            };
            let mut upd_entry = c.prepare(
                "UPDATE agent_history_snapshot_entries SET entry_json = ?1
                 WHERE snapshot = ?2 AND ordinal = ?3",
            )?;
            for (ordinal, raw) in entries {
                let Ok(mut val) = serde_json::from_str::<Value>(&raw) else {
                    continue;
                };
                if transform_snapshot_entry_json(c, &mut val)? {
                    upd_entry.execute(params![
                        serde_json::to_string(&val)?,
                        &snapshot_id,
                        ordinal
                    ])?;
                    round_changed = true;
                }
            }

            // Remap pins & run_refs (including this snapshot's own manifest pin and any
            // nested child snapshot manifest pins recorded in v115_content_map).
            let remapped_pins: Vec<(i64, i64)> = {
                let mut stmt = c.prepare(
                    "SELECT p.content_id, m.new_id
                     FROM agent_history_snapshot_pins p
                     JOIN v115_content_map m ON m.old_id = p.content_id
                     WHERE p.snapshot = ?1",
                )?;
                stmt.query_map([&snapshot_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<Result<_, _>>()?
            };
            for (old_cid, new_cid) in remapped_pins {
                c.execute(
                    "INSERT OR IGNORE INTO agent_history_snapshot_pins(snapshot, content_id) VALUES (?1, ?2)",
                    params![&snapshot_id, new_cid],
                )?;
                c.execute(
                    "DELETE FROM agent_history_snapshot_pins WHERE snapshot = ?1 AND content_id = ?2",
                    params![&snapshot_id, old_cid],
                )?;
                round_changed = true;
            }

            let remapped_run_refs: Vec<(String, i64, i64)> = {
                let mut stmt = c.prepare(
                    "SELECT r.run, r.content_id, m.new_id
                     FROM agent_history_snapshot_run_refs r
                     JOIN v115_content_map m ON m.old_id = r.content_id
                     WHERE r.snapshot = ?1",
                )?;
                stmt.query_map([&snapshot_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect::<Result<_, _>>()?
            };
            for (run, old_cid, new_cid) in remapped_run_refs {
                c.execute(
                    "INSERT OR IGNORE INTO agent_history_snapshot_run_refs(snapshot, run, content_id)
                     VALUES (?1, ?2, ?3)",
                    params![&snapshot_id, &run, new_cid],
                )?;
                c.execute(
                    "DELETE FROM agent_history_snapshot_run_refs
                     WHERE snapshot = ?1 AND run = ?2 AND content_id = ?3",
                    params![&snapshot_id, &run, old_cid],
                )?;
                round_changed = true;
            }
        }

        if round_manifest_changed {
            let newly_affected = migrate_snapshot_adopting_runs(c, index)?;
            if !newly_affected.is_empty() {
                migrate_namespaces_forward_causal_for_sessions(c, index, &newly_affected)?;
                round_changed = true;
            }
        }

        if round_changed {
            ever_changed = true;
        } else {
            break;
        }
    }

    Ok(ever_changed)
}

fn migrate_history_checkpoints(c: &Connection) -> Result<(), StoreError> {
    migrate_history_checkpoint_table(c, "history_checkpoint_heads", "session_id", "head_json")?;
    migrate_history_checkpoint_table(
        c,
        "history_checkpoint_publications",
        "request_key",
        "publication_json",
    )?;
    migrate_history_checkpoint_table(c, "history_checkpoint_loads", "load_key", "result_json")?;
    Ok(())
}

fn transform_checkpoint_json(c: &Connection, val: &mut Value) -> Result<bool, StoreError> {
    let mut changed = false;
    match val {
        Value::Object(map) => {
            if map.get("kind").and_then(Value::as_str) == Some("unavailable")
                && map.get("reason").and_then(Value::as_str) == Some("bot")
            {
                map.insert("reason".to_owned(), Value::String("baka".to_owned()));
                changed = true;
            }
            if let (Some(owner_val), Some(Value::String(session)), Some(through_seq)) = (
                map.get("owner"),
                map.get("session"),
                map.get("throughSequence").and_then(Value::as_u64),
            ) && map.contains_key("digest")
            {
                let owner_json = serde_json::to_string(owner_val)?;
                if let Some(new_digest) =
                    lookup_history_digest(c, &owner_json, session, through_seq)?
                    && map.get("digest").and_then(Value::as_str) != Some(new_digest.as_str())
                {
                    map.insert("digest".to_owned(), Value::String(new_digest));
                    changed = true;
                }
            }
            for child in map.values_mut() {
                changed |= transform_checkpoint_json(c, child)?;
            }
        }
        Value::Array(items) => {
            for item in items {
                changed |= transform_checkpoint_json(c, item)?;
            }
        }
        _ => {}
    }
    Ok(changed)
}

fn migrate_history_checkpoint_table(
    c: &Connection,
    table: &str,
    pk_col: &str,
    json_col: &str,
) -> Result<(), StoreError> {
    let mut select = c.prepare(&format!(
        "SELECT rowid, {pk_col}, {json_col} FROM {table} WHERE rowid > ?1 ORDER BY rowid LIMIT 1"
    ))?;
    let mut update = c.prepare(&format!(
        "UPDATE {table} SET {json_col} = ?1 WHERE rowid = ?2"
    ))?;
    let mut after = 0i64;
    while let Some(row) = select.query([after])?.next()? {
        after = row.get(0)?;
        let raw: String = row.get(2)?;
        let Ok(mut val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if transform_checkpoint_json(c, &mut val)? {
            update.execute(params![serde_json::to_string(&val)?, after])?;
        }
    }
    Ok(())
}

// Re-export helpers for cold_archive::migrate_archives_v115
fn collect_json_sha_digests(val: &Value, out: &mut HashSet<String>) {
    match val {
        Value::Object(map) => {
            if let Some(d) = map.get("digest").and_then(Value::as_str)
                && d.starts_with("sha256:")
            {
                out.insert(d.to_owned());
            }
            for child in map.values() {
                collect_json_sha_digests(child, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_json_sha_digests(item, out);
            }
        }
        _ => {}
    }
}

pub(crate) type ShaRemapMap = HashMap<String, (String, u64)>;

pub(crate) struct ArchiveTypedIndexes<'a> {
    pub fact_blobs: &'a BTreeSet<u32>,
    pub request_spec_blobs: &'a BTreeSet<u32>,
    pub external_steering_blobs: &'a BTreeSet<u32>,
}

pub(crate) struct ArchiveMigrationResult {
    pub tail_prefix_digest: [u8; 32],
    pub remapped_descriptors: ShaRemapMap,
    /// Hot `agent_run_specs` updates for archived Runs whose `RunSpec` changed.
    pub remapped_run_specs: Vec<(String, Vec<u8>)>,
    /// Archive blob slots holding externally-remapped blobs (e.g. adopted snapshot manifests)
    /// that must be refreshed from SQLite `contents` so pins/refs stay aligned on thaw.
    pub remapped_external_blobs: Vec<(usize, String)>,
}

pub(crate) fn migrate_archive_blobs_and_history(
    owner_json: &str,
    session: &str,
    blobs: &mut Vec<(String, Vec<u8>)>,
    indexes: ArchiveTypedIndexes<'_>,
    external_sha_map: &ShaRemapMap,
    history_entries: &mut [(i64, String, u32)], // (sequence, prefix_digest, fact_body_blob)
) -> Result<Option<ArchiveMigrationResult>, StoreError> {
    let fact_blob_indices = indexes.fact_blobs;
    let request_spec_blob_indices = indexes.request_spec_blobs;
    let external_steering_blob_indices = indexes.external_steering_blobs;
    let mut sha_map: BTreeMap<String, (String, u64)> = BTreeMap::new();
    let mut remapped_descriptors: HashMap<String, (String, u64)> = HashMap::new();
    let mut remapped_run_specs: Vec<(String, Vec<u8>)> = Vec::new();
    let mut remapped_external_blobs: Vec<(usize, String)> = Vec::new();
    let mut source_cut_changes: HashMap<String, SourceCutChange> = HashMap::new();
    let mut sha_to_idx: HashMap<String, usize> = blobs
        .iter()
        .enumerate()
        .map(|(idx, (sha, _))| (sha.clone(), idx))
        .collect();
    let mut any_changed = false;

    // Protect any blob referenced by a Cell fact (user Code Mode store() payloads)
    // so it can never be mutated in place even if content coincides with another blob.
    let mut cell_protected_indices: HashSet<usize> = HashSet::new();
    let mut run_admitted_specs: Vec<(String, usize)> = Vec::new();
    let mut ext_steering_indices: BTreeSet<usize> = external_steering_blob_indices
        .iter()
        .map(|&i| i as usize)
        .collect();

    for &fact_idx_u32 in fact_blob_indices {
        let fact_idx = fact_idx_u32 as usize;
        let Ok(fact_val) = serde_json::from_slice::<Value>(&blobs[fact_idx].1) else {
            continue;
        };
        match fact_val.pointer("/fact/kind").and_then(Value::as_str) {
            Some("cell") => {
                let mut digests = HashSet::new();
                collect_json_sha_digests(&fact_val, &mut digests);
                for d in digests {
                    if let Some(&idx) = sha_to_idx.get(&d) {
                        cell_protected_indices.insert(idx);
                    }
                }
            }
            Some("run_admitted") => {
                if let Some(spec_sha) = fact_val
                    .pointer("/fact/spec/digest")
                    .and_then(Value::as_str)
                    && let Some(&spec_idx) = sha_to_idx.get(spec_sha)
                {
                    let run_str = fact_val
                        .get("run")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    run_admitted_specs.push((run_str, spec_idx));
                }
            }
            Some("external_steering") => {
                if fact_val.pointer("/fact/event/kind").and_then(Value::as_str) == Some("prepared")
                    && let Some(desc_sha) = fact_val
                        .pointer("/fact/event/descriptor/digest")
                        .and_then(Value::as_str)
                    && let Some(&desc_idx) = sha_to_idx.get(desc_sha)
                {
                    ext_steering_indices.insert(desc_idx);
                }
            }
            _ => {}
        }
    }

    let rewrite_blob = |blobs: &mut Vec<(String, Vec<u8>)>,
                        sha_map: &mut BTreeMap<String, (String, u64)>,
                        sha_to_idx: &mut HashMap<String, usize>,
                        protected: &HashSet<usize>,
                        idx: usize,
                        val: &Value|
     -> Result<(String, String, u64), StoreError> {
        let new_bytes = serde_json::to_vec(val)?;
        let new_sha = format!("sha256:{}", hex::encode(Sha256::digest(&new_bytes)));
        let new_len = new_bytes.len() as u64;
        let old_sha = blobs[idx].0.clone();
        if protected.contains(&idx) {
            let new_idx = blobs.len();
            blobs.push((new_sha.clone(), new_bytes));
            sha_map.insert(old_sha.clone(), (new_sha.clone(), new_len));
            sha_to_idx.insert(new_sha.clone(), new_idx);
        } else {
            blobs[idx].0 = new_sha.clone();
            blobs[idx].1 = new_bytes;
            sha_map.insert(old_sha.clone(), (new_sha.clone(), new_len));
            sha_to_idx.insert(new_sha.clone(), idx);
        }
        Ok((old_sha, new_sha, new_len))
    };

    // Pass 1 (typed): RunAdmitted -> RunSpec -> RunInput.
    let mut run_languages: HashMap<String, maka_agent_facts::language::Language> = HashMap::new();
    let mut visited_specs: HashSet<usize> = HashSet::new();
    let mut visited_inputs: HashSet<usize> = HashSet::new();
    let mut recorded_external_blob_slots: HashSet<usize> = HashSet::new();
    for (run_str, spec_idx) in run_admitted_specs {
        let Ok(mut spec_val) = serde_json::from_slice::<Value>(&blobs[spec_idx].1) else {
            continue;
        };
        if !run_str.is_empty()
            && let Some(lang_val) = spec_val.get("language")
            && let Ok(lang) =
                serde_json::from_value::<maka_agent_facts::language::Language>(lang_val.clone())
        {
            run_languages.insert(run_str.clone(), lang);
        }
        if !visited_specs.insert(spec_idx) {
            continue;
        }
        // Track any externally-remapped adopted snapshot manifest blob packed inside this archive
        // so cold_archive refreshes its bytes/sha in place and pins remain valid on thaw.
        if let Some(orig_src_sha) = spec_val
            .pointer("/origin/source/digest")
            .and_then(Value::as_str)
            .map(str::to_owned)
            && let Some((new_manifest_sha, _)) = external_sha_map.get(&orig_src_sha)
            && let Some(&manifest_idx) = sha_to_idx.get(&orig_src_sha)
            && !cell_protected_indices.contains(&manifest_idx)
            && recorded_external_blob_slots.insert(manifest_idx)
        {
            remapped_external_blobs.push((manifest_idx, new_manifest_sha.clone()));
        }
        if let Some(input_sha) = spec_val
            .pointer("/input/digest")
            .and_then(Value::as_str)
            .map(str::to_owned)
            && let Some(&input_idx) = sha_to_idx.get(&input_sha)
            && visited_inputs.insert(input_idx)
            && let Ok(mut input_val) = serde_json::from_slice::<Value>(&blobs[input_idx].1)
        {
            if let Some(hs_sha) = input_val
                .pointer("/source/digest")
                .and_then(Value::as_str)
                .map(str::to_owned)
                && let Some((new_manifest_sha, _)) = external_sha_map.get(&hs_sha)
                && let Some(&manifest_idx) = sha_to_idx.get(&hs_sha)
                && !cell_protected_indices.contains(&manifest_idx)
                && recorded_external_blob_slots.insert(manifest_idx)
            {
                remapped_external_blobs.push((manifest_idx, new_manifest_sha.clone()));
            }
            if transform_run_input_json(&mut input_val, &mut |s| {
                Ok(sha_map.get(s).or_else(|| external_sha_map.get(s)).cloned())
            })? {
                rewrite_blob(
                    blobs,
                    &mut sha_map,
                    &mut sha_to_idx,
                    &cell_protected_indices,
                    input_idx,
                    &input_val,
                )?;
                any_changed = true;
            }
        }
        if remap_all_content_refs(&mut spec_val, &mut |s| {
            Ok(sha_map.get(s).or_else(|| external_sha_map.get(s)).cloned())
        })? {
            let (_, new_spec_sha, _) = rewrite_blob(
                blobs,
                &mut sha_map,
                &mut sha_to_idx,
                &cell_protected_indices,
                spec_idx,
                &spec_val,
            )?;
            if !run_str.is_empty()
                && let Some(&final_idx) = sha_to_idx.get(&new_spec_sha)
            {
                remapped_run_specs.push((run_str, blobs[final_idx].1.clone()));
            }
            any_changed = true;
        }
    }

    // Pass 2a (typed): RequestSpec.steering[] -> RootSourceMessage.
    let mut visited_sources: HashSet<usize> = HashSet::new();
    for &req_idx_u32 in request_spec_blob_indices {
        let req_idx = req_idx_u32 as usize;
        let Ok(req_val) = serde_json::from_slice::<Value>(&blobs[req_idx].1) else {
            continue;
        };
        if let Some(Value::Array(steering)) = req_val.get("steering") {
            for item in steering {
                let Some(s_sha) = item.get("digest").and_then(Value::as_str) else {
                    continue;
                };
                if sha_map.contains_key(s_sha) {
                    continue;
                }
                let Some(&s_idx) = sha_to_idx.get(s_sha) else {
                    continue;
                };
                if !visited_sources.insert(s_idx) {
                    continue;
                }
                if let Ok(mut src_val) = serde_json::from_slice::<Value>(&blobs[s_idx].1)
                    && transform_root_source_message(&mut src_val)
                {
                    rewrite_blob(
                        blobs,
                        &mut sha_map,
                        &mut sha_to_idx,
                        &cell_protected_indices,
                        s_idx,
                        &src_val,
                    )?;
                    any_changed = true;
                }
            }
        }
    }

    // Pass 2b (typed): ExternalSteeringSpec -> sources[].source (RootSourceMessage) + recomputed input.
    for desc_idx in ext_steering_indices {
        let Ok(mut spec) = serde_json::from_slice::<crate::external_steering::ExternalSteeringSpec>(
            &blobs[desc_idx].1,
        ) else {
            continue;
        };
        let mut sources_changed = false;
        for src in &mut spec.sources {
            let old_src_sha = src.source.digest.clone();
            if !sha_map.contains_key(&old_src_sha)
                && let Some(&s_idx) = sha_to_idx.get(&old_src_sha)
                && visited_sources.insert(s_idx)
                && let Ok(mut src_val) = serde_json::from_slice::<Value>(&blobs[s_idx].1)
                && transform_root_source_message(&mut src_val)
            {
                rewrite_blob(
                    blobs,
                    &mut sha_map,
                    &mut sha_to_idx,
                    &cell_protected_indices,
                    s_idx,
                    &src_val,
                )?;
                any_changed = true;
            }
            if let Some((new_sha, new_bytes)) = sha_map
                .get(&old_src_sha)
                .or_else(|| external_sha_map.get(&old_src_sha))
                .cloned()
            {
                src.source = ContentRef {
                    digest: new_sha,
                    bytes: new_bytes,
                };
                sources_changed = true;
            }
        }
        if !sources_changed {
            continue;
        }
        let lang = run_languages
            .get(&spec.execution.run_id.to_string())
            .copied()
            .unwrap_or_default();
        let mut source_inputs = Vec::with_capacity(spec.sources.len());
        for src in &spec.sources {
            let &s_idx = sha_to_idx
                .get(&src.source.digest)
                .ok_or_else(|| invalid("missing archived external steering source blob"))?;
            let original: maka_agent_facts::message::RootSourceMessage =
                serde_json::from_slice(&blobs[s_idx].1)?;
            original.validate().map_err(invalid)?;
            source_inputs.push(original.into_attributed_input(lang));
        }
        let aggregated = maka_agent_facts::message::aggregate(source_inputs.iter());
        let agg_val = serde_json::to_value(&aggregated)?;
        if let Some(inp_idx) = sha_to_idx.get(&spec.input.digest).copied() {
            let (_, new_inp_sha, new_inp_len) = rewrite_blob(
                blobs,
                &mut sha_map,
                &mut sha_to_idx,
                &cell_protected_indices,
                inp_idx,
                &agg_val,
            )?;
            spec.input = ContentRef {
                digest: new_inp_sha,
                bytes: new_inp_len,
            };
        }
        let spec_val = serde_json::to_value(&spec)?;
        let (old_desc_sha, new_desc_sha, new_desc_len) = rewrite_blob(
            blobs,
            &mut sha_map,
            &mut sha_to_idx,
            &cell_protected_indices,
            desc_idx,
            &spec_val,
        )?;
        remapped_descriptors.insert(old_desc_sha, (new_desc_sha, new_desc_len));
        any_changed = true;
    }

    // Pass 3: single forward causal pass over history_entries in ascending sequence order,
    // updating RequestSource cuts, RequestSpecs, CompactedContexts, Facts, and prefix_digest.
    history_entries.sort_by_key(|(seq, _, _)| *seq);
    let owner: RunOwner = serde_json::from_str(owner_json)?;
    let mut prefix = seed_prefix_digest(&owner, session)?;
    let mut prefix_dirty = false;
    let mut prefix_by_seq: HashMap<u64, String> = history_entries
        .iter()
        .map(|(seq, digest, _)| (*seq as u64, digest.clone()))
        .collect();

    for (seq, prefix_digest, body_blob) in history_entries.iter_mut() {
        let fact_idx = *body_blob as usize;
        let Ok(mut fact_val) = serde_json::from_slice::<Value>(&blobs[fact_idx].1) else {
            if prefix_dirty {
                prefix = chain_prefix_digest(&prefix, *seq as u64, &blobs[fact_idx].0)?;
                *prefix_digest = prefix.clone();
                prefix_by_seq.insert(*seq as u64, prefix.clone());
            } else {
                prefix = prefix_digest.clone();
            }
            continue;
        };

        let kind = fact_val
            .pointer("/fact/kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();

        match kind.as_str() {
            "step_prepared" | "proactive_summary_prepared" => {
                if let Some(req_sha) = fact_val
                    .pointer("/fact/request/digest")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    && let Some(&req_idx) = sha_to_idx.get(&req_sha)
                    && let Ok(mut req_val) = serde_json::from_slice::<Value>(&blobs[req_idx].1)
                {
                    let mut cut_change: Option<SourceCutChange> = None;
                    if let Some(src_sha) = req_val
                        .pointer("/sourceCapture/digest")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                    {
                        if let Some(existing) = source_cut_changes.get(&src_sha).cloned() {
                            cut_change = Some(existing);
                        } else if prefix_dirty
                            && let Some(&src_idx) = sha_to_idx.get(&src_sha)
                            && let Ok(mut src_val) =
                                serde_json::from_slice::<Value>(&blobs[src_idx].1)
                            && let Some(chg) = transform_request_source_json(
                                &mut src_val,
                                |cut_owner, cut_session, cut_seq| {
                                    if cut_owner == owner_json && cut_session == session {
                                        return Ok(prefix_by_seq.get(&cut_seq).cloned());
                                    }
                                    Ok(None)
                                },
                            )?
                        {
                            let (old_s, new_s, _) = rewrite_blob(
                                blobs,
                                &mut sha_map,
                                &mut sha_to_idx,
                                &cell_protected_indices,
                                src_idx,
                                &src_val,
                            )?;
                            source_cut_changes.insert(old_s, chg.clone());
                            source_cut_changes.insert(new_s, chg.clone());
                            cut_change = Some(chg);
                            any_changed = true;
                        }
                    }

                    if let Some(proj_sha) = req_val
                        .pointer("/projection/digest")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        && !sha_map.contains_key(&proj_sha)
                        && let Some(&proj_idx) = sha_to_idx.get(&proj_sha)
                        && let Ok(mut proj_val) =
                            serde_json::from_slice::<Value>(&blobs[proj_idx].1)
                        && transform_projection_json(&mut proj_val, &mut |s| {
                            Ok(sha_map.get(s).or_else(|| external_sha_map.get(s)).cloned())
                        })?
                    {
                        rewrite_blob(
                            blobs,
                            &mut sha_map,
                            &mut sha_to_idx,
                            &cell_protected_indices,
                            proj_idx,
                            &proj_val,
                        )?;
                        any_changed = true;
                    }

                    if transform_request_spec_json(&mut req_val, cut_change.as_ref(), &mut |s| {
                        Ok(sha_map.get(s).or_else(|| external_sha_map.get(s)).cloned())
                    })? {
                        rewrite_blob(
                            blobs,
                            &mut sha_map,
                            &mut sha_to_idx,
                            &cell_protected_indices,
                            req_idx,
                            &req_val,
                        )?;
                        any_changed = true;
                    }
                }
            }
            "context_compacted" => {
                if (prefix_dirty || !source_cut_changes.is_empty())
                    && let Some(cc_sha) = fact_val
                        .pointer("/fact/baseline/digest")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                    && let Some(&cc_idx) = sha_to_idx.get(&cc_sha)
                    && let Ok(mut cc_val) = serde_json::from_slice::<Value>(&blobs[cc_idx].1)
                {
                    let cut_change = cc_val
                        .pointer("/sourceCapture/digest")
                        .and_then(Value::as_str)
                        .and_then(|s| source_cut_changes.get(s).cloned());
                    if transform_compacted_context_json(
                        &mut cc_val,
                        cut_change.as_ref(),
                        &mut |s| Ok(sha_map.get(s).or_else(|| external_sha_map.get(s)).cloned()),
                    )? {
                        rewrite_blob(
                            blobs,
                            &mut sha_map,
                            &mut sha_to_idx,
                            &cell_protected_indices,
                            cc_idx,
                            &cc_val,
                        )?;
                        any_changed = true;
                    }
                }
            }
            _ => {}
        }

        if kind != "cell"
            && transform_fact_record_json(&mut fact_val, &mut |s| {
                Ok(sha_map.get(s).or_else(|| external_sha_map.get(s)).cloned())
            })?
        {
            rewrite_blob(
                blobs,
                &mut sha_map,
                &mut sha_to_idx,
                &cell_protected_indices,
                fact_idx,
                &fact_val,
            )?;
            any_changed = true;
            prefix_dirty = true;
        }

        if prefix_dirty {
            prefix = chain_prefix_digest(&prefix, *seq as u64, &blobs[fact_idx].0)?;
            *prefix_digest = prefix.clone();
            prefix_by_seq.insert(*seq as u64, prefix.clone());
        } else {
            prefix = prefix_digest.clone();
        }
    }

    if !any_changed {
        return Ok(None);
    }

    Ok(Some(ArchiveMigrationResult {
        tail_prefix_digest: encode_prefix_digest(&prefix)?,
        remapped_descriptors,
        remapped_run_specs,
        remapped_external_blobs,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ContentBlob, MIGRATIONS};
    use maka_agent_facts::durable::{FactId, RunId, RunOwner, SCHEMA_VERSION, StepId};
    use maka_event_log::migration;
    use maka_plugin_core::{
        composition::InstanceId,
        contract::{Contract, Interface, Method, MethodMode, Transport},
        deployment::DeploymentRef,
        operation::{
            OperationCleanup, OperationOutcome, OperationResult, Receipt, RecoveryContract,
        },
    };
    use rusqlite::Connection;
    use std::collections::BTreeMap;
    use uuid::Uuid;

    fn combined_migrations_before_115() -> Vec<migration::Migration> {
        let mut all: Vec<migration::Migration> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(MIGRATIONS.iter())
            .filter(|m| m.version < 115)
            .copied()
            .collect();
        all.sort_by_key(|m| m.version);
        all
    }

    fn combined_all_migrations() -> Vec<migration::Migration> {
        let mut all: Vec<migration::Migration> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(MIGRATIONS.iter())
            .copied()
            .collect();
        all.sort_by_key(|m| m.version);
        all
    }

    fn setup_pre_115_db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        maka_event_log::content::register_sql_functions(&db).unwrap();
        let pre = combined_migrations_before_115();
        migration::run(&db, &pre).unwrap();
        db
    }

    #[test]
    fn v115_migrates_plugin_data_tombstones_scheduler_and_watch_boundary() {
        let db = setup_pre_115_db();
        let worker_run = RunId::new();
        let legacy_req_id = hex::encode(Sha256::digest(
            format!("bot-worker/w-1/{worker_run}").as_bytes(),
        ))[..32]
            .to_owned();

        db.execute_batch(
            r#"
            INSERT INTO plugin_data(package_id, scope_id, key, revision, value_json) VALUES
                ('maka.bot', 'profile', 'bot', 3, '{"sessionId":"s-baka"}'),
                ('maka.bot', 'profile', 'ma_inst_bot', 2, '{"sessionId":"s-baka-2"}'),
                ('maka.bot', 'profile', 'former/s-old', 1, '{}'),
                ('maka.bot', 'profile', 'deleted/tombstone', 4, NULL),
                ('maka.bot', 'profile', 'watch/w-1', 2, '{}'),
                ('maka.bot', 'profile', 'outbox/s-baka/head', 5,
                    '{"through":1,"choiceResolution":{"sequence":1,"resolution":{"kind":"dismissed","dismissedBy":"bot","resolvedAt":10}},"choiceResolutions":[{"sequence":1,"resolution":{"kind":"dismissed","dismissedBy":"bot","resolvedAt":10}}]}'),
                ('maka.bot', 'profile', 'outbox/s-baka/message/00000000000000000001', 1,
                    '{"sequence":1,"text":"keep bot prose","choices":{"id":"c1","resolution":{"kind":"dismissed","dismissedBy":"bot","resolvedAt":10}}}'),
                ('maka.agent.scheduler', 'profile', 'discovery/active', 1,
                    '[{"fire_id":"f1","task_id":"t1","bot":"s-baka","worker":"w-1","request":"r1"}]'),
                ('maka.agent.scheduler', 'profile', 'task:t1', 2,
                    '{"task":{"id":"t1"},"pauseSource":"bot"}');
            "#,
        )
        .unwrap();

        let spec_blob = ContentBlob::json(&json!({"dummy": true})).unwrap();
        let spec_cid = spec_blob.store(&db).unwrap();
        db.execute(
            r#"INSERT INTO agent_run_specs(run, schema_version, owner, session, spec_content_id) VALUES (?1, 1, '"o"', 'w-1', ?2)"#,
            params![worker_run.to_string(), spec_cid],
        )
        .unwrap();
        db.execute(
            r#"INSERT INTO agent_runs(run, schema_version, owner, session, admission_sequence, local, revision, control_version, stopped, terminal, tokens, retries, cancelled_by_risk, replans)
             VALUES (?1, 1, '"o"', 'w-1', 1, 1, 1, 1, 1, '"completed"', 0, 0, 0, '[]')"#,
            params![worker_run.to_string()],
        )
        .unwrap();
        db.execute(
            r#"INSERT INTO agent_queue_items(session, request, message, owner, position, lane, state, shared, entry_json)
             VALUES ('s-baka', ?1, 'm-wake-1', '"o"', 1, 'followup', 'pending', 0, '{}')"#,
            params![legacy_req_id],
        )
        .unwrap();

        let all = combined_all_migrations();
        let before_work = &all[..all.partition_point(|m| m.version < 117)];
        migration::run(&db, before_work).unwrap();
        migration::run(&db, before_work).unwrap();

        let remaining_bot: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM plugin_data WHERE package_id = 'maka.bot'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining_bot, 0);

        let baka_val: String = db
            .query_row(
                "SELECT value_json FROM plugin_data WHERE package_id = 'maka.baka' AND scope_id = 'profile' AND key = 'baka'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(baka_val, r#"{"sessionId":"s-baka"}"#);

        let prefixed_val: String = db
            .query_row(
                "SELECT value_json FROM plugin_data WHERE package_id = 'maka.baka' AND scope_id = 'profile' AND key = 'ma_inst_baka'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(prefixed_val, r#"{"sessionId":"s-baka-2"}"#);

        let tombstone: Option<String> = db
            .query_row(
                "SELECT value_json FROM plugin_data WHERE package_id = 'maka.baka' AND scope_id = 'profile' AND key = 'deleted/tombstone'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tombstone, None);

        let head_val: Value = serde_json::from_str(
            &db.query_row::<String, _, _>(
                "SELECT value_json FROM plugin_data WHERE package_id = 'maka.baka' AND key = 'outbox/s-baka/head'",
                [],
                |r| r.get(0),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            head_val["choiceResolution"]["resolution"]["dismissedBy"],
            "baka"
        );
        assert_eq!(
            head_val["choiceResolutions"][0]["resolution"]["dismissedBy"],
            "baka"
        );

        let msg_val: Value = serde_json::from_str(
            &db.query_row::<String, _, _>(
                "SELECT value_json FROM plugin_data WHERE package_id = 'maka.baka' AND key = 'outbox/s-baka/message/00000000000000000001'",
                [],
                |r| r.get(0),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(msg_val["choices"]["resolution"]["dismissedBy"], "baka");
        assert_eq!(msg_val["text"], "keep bot prose");

        let watch_val: Value = serde_json::from_str(
            &db.query_row::<String, _, _>(
                "SELECT value_json FROM plugin_data WHERE package_id = 'maka.baka' AND key = 'watch/w-1'",
                [],
                |r| r.get(0),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(watch_val["notified"], worker_run.to_string());

        migration::run(&db, &all).unwrap();
        migration::run(&db, &all).unwrap();
        let live: bool = db
            .query_row(
                "SELECT value_json IS NOT NULL FROM plugin_data
                 WHERE package_id='maka.baka' AND scope_id='profile' AND key='watch/w-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!live, "the legacy wake was already enqueued");

        let disc: Value = serde_json::from_str(
            &db.query_row::<String, _, _>(
                "SELECT value_json FROM plugin_data WHERE package_id = 'maka.agent.scheduler' AND key = 'discovery/active'",
                [],
                |r| r.get(0),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(disc[0]["baka"], "s-baka");
        assert!(disc[0].get("bot").is_none());

        let task: Value = serde_json::from_str(
            &db.query_row::<String, _, _>(
                "SELECT value_json FROM plugin_data WHERE package_id = 'maka.agent.scheduler' AND key = 'task:t1'",
                [],
                |r| r.get(0),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(task["pauseSource"], "baka");
    }

    #[test]
    fn v117_preserves_new_work_and_unsettled_legacy_watches() {
        let db = Connection::open_in_memory().unwrap();
        let all = combined_all_migrations();
        migration::run(&db, &all[..all.partition_point(|m| m.version < 117)]).unwrap();
        let spec = ContentBlob::json(&json!({})).unwrap().store(&db).unwrap();
        let admit = |worker: &str, sequence: i64, terminal: Option<&str>| {
            let run = RunId::new().to_string();
            db.execute(
                "INSERT INTO agent_run_specs(run, schema_version, owner, session, spec_content_id)
                 VALUES (?1, 1, '{}', ?2, ?3)",
                params![run, worker, spec],
            )
            .unwrap();
            db.execute(
                "INSERT INTO agent_runs(run, schema_version, owner, session, admission_sequence, local,
                 revision, control_version, stopped, terminal, tokens, retries, cancelled_by_risk, replans)
                 VALUES (?1, 1, '{}', ?2, ?3, 1, 1, 1, 0, ?4, 0, 0, 0, '{}')",
                params![run, worker, sequence, terminal.map(|t| json!(t).to_string())],
            )
            .unwrap();
            run
        };
        for (worker, terminal) in [
            ("failed", "failed"),
            ("cancelled", "cancelled"),
            ("queued", "completed"),
            ("resumed", "completed"),
            ("unreported", "completed"),
            ("modern", "failed"),
        ] {
            let run = admit(worker, 1, Some(terminal));
            let watch = if worker == "modern" {
                json!({"notified":run,"mode":"delegated","adopted":false})
            } else {
                json!({"notified":run})
            };
            db.execute(
                "INSERT INTO plugin_data(package_id, scope_id, key, revision, value_json)
                 VALUES ('maka.baka', 'profile', ?1, 1, ?2)",
                params![format!("watch/{worker}"), watch.to_string()],
            )
            .unwrap();
        }
        admit("resumed", 2, None);
        admit("unreported", 2, Some("failed"));
        db.execute(
            "INSERT INTO agent_queue_items(session,request,message,owner,position,lane,state,entry_json)
             VALUES ('queued','req','msg','{}',1,'followup','pending','{}')", [],
        ).unwrap();
        migration::run(&db, &all).unwrap();
        let live = db
            .prepare(
                "SELECT key FROM plugin_data WHERE package_id='maka.baka'
                 AND value_json IS NOT NULL ORDER BY key",
            )
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            live,
            [
                "watch/modern",
                "watch/queued",
                "watch/resumed",
                "watch/unreported"
            ]
        );
    }

    #[test]
    fn v115_aborts_on_plugin_data_key_conflict_without_partial_writes() {
        let db = setup_pre_115_db();
        db.execute_batch(
            r#"
            INSERT INTO plugin_data(package_id, scope_id, key, revision, value_json) VALUES
                ('maka.bot', 'profile', 'bot', 1, '{"sessionId":"old"}'),
                ('maka.baka', 'profile', 'baka', 1, '{"sessionId":"existing"}');
            "#,
        )
        .unwrap();

        let all = combined_all_migrations();
        let err = migration::run(&db, &all).unwrap_err();
        assert!(
            matches!(err, StoreError::InvalidTransition(_)),
            "expected conflict error, got {err:?}"
        );
        let bot_count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM plugin_data WHERE package_id = 'maka.bot'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bot_count, 1);
    }

    #[test]
    fn v115_migrates_authentic_run_input_queue_request_source_compaction_and_preserves_session_values()
     {
        use maka_agent_facts::{
            accounting::ModelEvidence,
            composition::RequestComposition,
            context::{
                CheckpointContent, CheckpointMode, CompactedContext, ContextCheckpoint,
                ModelPurpose,
            },
            durable::{BackendSpec, Budget, RequestSpec, RunOrigin, RunSpec, Trigger},
            execution::{CollaborationMode, ModelBinding},
            history_snapshot::{HistoryCut, RequestSource},
            input::{DeliveredMessage, MessageInput, QuoteRef, RunInput},
            language::Language,
            message::{MessageDisposition, MessageOrigin, Placement, RootSourceMessage},
        };
        use maka_plugin_core::operation::RecoveryRef;

        let db = setup_pre_115_db();
        let dep = Uuid::new_v4();
        let ns: InstanceId = serde_json::from_value(json!([Uuid::new_v4()])).unwrap();
        let ns_json = serde_json::to_string(&ns).unwrap();
        let op_id = Uuid::new_v4();
        let owner = RunOwner {
            deployment: dep,
            namespace: ns.clone(),
        };
        let owner_json = serde_json::to_string(&owner).unwrap();

        // --- P0-5: operation contract + operation + intent (RecoveryRef preserved verbatim; returned payload upgraded) ---
        let legacy_contract = Contract {
            name: "maka.agent.Agent".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::from([(
                    "respondBotChoice".into(),
                    Method {
                        progress: None,
                        mode: MethodMode::Mutation,
                        input: json!({
                            "type": "object",
                            "properties": { "isBot": { "type": "boolean" } }
                        })
                        .into(),
                        output: json!({
                            "type": "object",
                            "properties": { "isBot": { "type": "boolean" } }
                        })
                        .into(),
                        resources: BTreeMap::new(),
                    },
                )]),
            },
        };
        let old_contract_digest = legacy_contract.digest().unwrap();
        db.execute(
            "INSERT INTO application_operation_contracts(digest, contract_json) VALUES (?1, ?2)",
            params![
                &old_contract_digest,
                serde_json::to_string(&legacy_contract).unwrap()
            ],
        )
        .unwrap();

        let legacy_req_json = json!({
            "source": { "stateDomain": "a".repeat(64), "deployment": dep, "revision": 1 },
            "origin": null,
            "namespace": ns,
            "consumer": ns,
            "export": "agent",
            "method": "respondBotChoice",
            "operation": op_id,
            "contract": {
                "name": "maka.agent.Agent",
                "version": 1,
                "transport": "remote",
                "digest": old_contract_digest,
            },
            "input": { "sessionId": "s-1", "quotes": [{ "sourceMessageId": "bot/7", "text": "bot/7 raw text" }] },
            "capture": null
        });
        let old_req_str = serde_json::to_string(&legacy_req_json).unwrap();
        let old_outcome_val = OperationResult::Success {
            value: json!({ "isBot": true, "dismissedBy": "bot", "text": "bot prose stays" }),
        };
        let old_outcome_blob = ContentBlob::json(&old_outcome_val).unwrap();
        let old_outcome_cid = old_outcome_blob.store(&db).unwrap();
        db.execute(
            r#"INSERT INTO application_operations(deployment, namespace, operation, source_revision, request_json, request_encoding, outcome_content_id, outcome_json, cleanup_json, contract_digest)
             VALUES (?1, ?2, ?3, 1, ?4, 0, ?5, '{"kind":"returned","result_version":1}', '{"kind":"confirmed"}', ?6)"#,
            params![
                dep.to_string(),
                &ns_json,
                op_id.to_string(),
                &old_req_str,
                old_outcome_cid,
                &old_contract_digest,
            ],
        )
        .unwrap();
        let old_ref = RecoveryRef {
            source: DeploymentRef {
                state_domain: "a".repeat(64),
                deployment: dep,
                revision: 1,
            },
            namespace: ns.clone(),
            export: "agent".into(),
            method: "respondBotChoice".into(),
            operation: op_id,
            fingerprint: format!("sha256-{}", "0".repeat(64)),
            contract: RecoveryContract {
                name: "maka.agent.Agent".into(),
                version: 1,
                transport: Transport::Remote,
                digest: old_contract_digest.clone(),
            },
            recovery: maka_plugin_core::operation::RecoveryProtocol::JournalV1,
        };
        let old_receipt = Receipt::Recorded {
            outcome: OperationOutcome::Returned {
                result: old_outcome_val,
            },
            cleanup: OperationCleanup::Confirmed,
        };
        db.execute(
            "INSERT INTO application_intents(deployment, consumer, operation, source_revision, reference_json, reference_encoding, recovery_json, recovery_encoding)
             VALUES (?1, '[]', ?2, 1, ?3, 0, ?4, 0)",
            params![
                dep.to_string(),
                op_id.to_string(),
                serde_json::to_string(&old_ref).unwrap(),
                serde_json::to_string(&Some(old_receipt)).unwrap(),
            ],
        )
        .unwrap();

        // --- P0-6: user Code Mode store() value in agent_session_values MUST NOT be mutated ---
        let user_store_val = json!({
            "isBot": true,
            "dismissedBy": "bot",
            "botOutboxSequence": 42,
            "surface": "bot"
        });
        let user_store_blob = ContentBlob::json(&user_store_val).unwrap();
        let user_store_cid = user_store_blob.store(&db).unwrap();
        db.execute(
            "INSERT INTO agent_session_values(session, key, value_content_id, fact_id) VALUES ('s-user', 'telegram_profile', ?1, 'f-sv')",
            [user_store_cid],
        )
        .unwrap();

        // --- Authentic pre-115 session with Run 1 (consumed queue bot_worker) + Run 2 (RequestSource + Compaction) + Pending queue ---
        let session = "s-hist";
        db.execute(
            "INSERT INTO agent_namespaces(owner, session) VALUES (?1, ?2)",
            params![&owner_json, session],
        )
        .unwrap();
        let ns_id: i64 = db
            .query_row(
                "SELECT id FROM agent_namespaces WHERE owner = ?1 AND session = ?2",
                params![&owner_json, session],
                |r| r.get(0),
            )
            .unwrap();

        let dummy_blob = ContentBlob::json(&json!({})).unwrap();
        let dummy_ref = dummy_blob.reference().clone();
        let dummy_cid = dummy_blob.store(&db).unwrap();

        let make_legacy_msg_input = |text: &str| {
            let mi = MessageInput {
                preparation: Vec::new(),
                text: text.into(),
                display_text: None,
                attachments: None,
                quotes: Some(vec![QuoteRef {
                    source_message_id: Some("baka/7".into()),
                    text: "quoted bot/7 text".into(),
                    label: None,
                    source_turn_id: None,
                    source_snapshot: None,
                    source: None,
                    note: None,
                    transcript: None,
                    is_reply: false,
                }]),
                directory_references: None,
                inline_references: None,
                stage_context: None,
                turn_recommendations: None,
            };
            let mut v = serde_json::to_value(&mi).unwrap();
            v["quotes"][0]["sourceMessageId"] = json!("bot/7");
            v
        };
        let make_legacy_root_source = |msg_id: &str, text: &str| {
            let original_mi = MessageInput::from(text.to_owned());
            let orig_digest = original_mi.content_digest().unwrap();
            let rsm = RootSourceMessage {
                message: DeliveredMessage {
                    message_id: msg_id.into(),
                    content: original_mi.clone(),
                    submitted_content_digest: orig_digest.clone(),
                    origin: Some(MessageOrigin::BakaWorker {
                        session_id: "w-9".into(),
                        run_id: None,
                    }),
                },
                unprepared_content: original_mi,
                submitted_placement: Placement::NextTurn,
                disposition: MessageDisposition::TurnStarted,
                submitted_intent: None,
                from_channel: false,
            };
            let mut v = serde_json::to_value(&rsm).unwrap();
            v["origin"]["kind"] = json!("bot_worker");
            v["content"] = make_legacy_msg_input(text);
            v["unprepared_content"] = make_legacy_msg_input(text);
            (v, orig_digest)
        };

        let (src1_json, src1_orig_digest) =
            make_legacy_root_source("m-1", "user wrote bot_worker and bot/7 in prose");
        let src1_blob = ContentBlob::json(&src1_json).unwrap();
        let src1_cid = src1_blob.store(&db).unwrap();

        let mut run1_input_json = serde_json::to_value(RunInput::Message {
            content: MessageInput::from("placeholder".to_owned()),
            request_fingerprint: Some("fp-1".into()),
            source_messages: Vec::new(),
        })
        .unwrap();
        run1_input_json["content"] =
            make_legacy_msg_input("user wrote bot_worker and bot/7 in prose");
        run1_input_json["source_messages"] = json!([src1_json]);
        let run1_input_blob = ContentBlob::json(&run1_input_json).unwrap();
        let run1_input_cid = run1_input_blob.store(&db).unwrap();

        let binding = ModelBinding {
            host_root_id: None,
            connection_id: "conn-1".into(),
            connection_slug: "fixture".into(),
            model: "fixture".into(),
        };
        let make_run_spec = |turn_id: &str, msg_id: &str, input_ref: ContentRef| RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: session.into(),
            owner: owner.clone(),
            turn_id: turn_id.into(),
            origin: RunOrigin::Local,
            trigger: Trigger::Message {
                message_id: msg_id.into(),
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
            host_capabilities: Default::default(),
            network_approval_ceiling: None,
            filesystem_approval_ceiling: None,
            backend: BackendSpec::Historical {},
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
            system_prompt: dummy_ref.clone(),
            tool_selection: dummy_ref.clone(),
            input: input_ref,
            budget: Budget {
                tokens: None,
                retries: 0,
                deadline: None,
            },
            budget_basis: None,
        };

        let run1 = RunId::new();
        let run1_spec = make_run_spec("t-1", "m-1", run1_input_blob.reference().clone());
        let run1_spec_blob = ContentBlob::json(&run1_spec).unwrap();
        let run1_spec_cid = run1_spec_blob.store(&db).unwrap();

        db.execute(
            "INSERT INTO agent_run_specs(run, schema_version, owner, session, spec_content_id) VALUES (?1, 1, ?2, ?3, ?4)",
            params![run1.to_string(), &owner_json, session, run1_spec_cid],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_content_pins(run, content_id) VALUES (?1, ?2), (?1, ?3), (?1, ?4), (?1, ?5)",
            params![run1.to_string(), src1_cid, run1_input_cid, run1_spec_cid, dummy_cid],
        )
        .unwrap();

        // Authentic consumed queue request for Run 1 + pending queue request for future Run 3
        let (pending_src_json, pending_orig_digest) =
            make_legacy_root_source("m-pending", "pending bot_worker prose");
        let pending_src_blob = ContentBlob::json(&pending_src_json).unwrap();
        let pending_src_cid = pending_src_blob.store(&db).unwrap();
        let mut pending_input_json = serde_json::to_value(RunInput::Message {
            content: MessageInput::from("placeholder".to_owned()),
            request_fingerprint: Some("fp-pending".into()),
            source_messages: Vec::new(),
        })
        .unwrap();
        pending_input_json["content"] = make_legacy_msg_input("pending bot_worker prose");
        pending_input_json["source_messages"] = json!([pending_src_json]);
        let pending_input_blob = ContentBlob::json(&pending_input_json).unwrap();
        let pending_input_cid = pending_input_blob.store(&db).unwrap();
        let pending_spec =
            make_run_spec("t-3", "m-pending", pending_input_blob.reference().clone());

        let q_ev1 = crate::queue::Event::Command {
            expected_revision: 0,
            resume_after_interrupt: None,
            edit: crate::queue::QueueEdit::Enqueue {
                request: Box::new(crate::queue::PreparedRequest {
                    id: crate::queue::RequestId("req-1".into()),
                    message_id: "m-1".into(),
                    spec: run1_spec.clone(),
                    enqueue_memory_epoch: None,
                    source: src1_blob.reference().clone(),
                    resources: dummy_ref.clone(),
                    required_tools: BTreeSet::new(),
                }),
                placement: crate::queue::Placement::Followup,
            },
        };
        let q_ev1_blob = ContentBlob::json(&q_ev1).unwrap();
        let q_ev1_cid = q_ev1_blob.store(&db).unwrap();

        let q_ev2 = crate::queue::Event::Consumed {
            cut: crate::queue::Consume {
                session: session.into(),
                requests: vec![crate::queue::RequestId("req-1".into())],
                expected_revision: 1,
            },
            run: run1,
            target: crate::queue::DeliveryTarget::Run,
        };
        let q_ev2_blob = ContentBlob::json(&q_ev2).unwrap();
        let q_ev2_cid = q_ev2_blob.store(&db).unwrap();

        let q_ev3 = crate::queue::Event::Command {
            expected_revision: 2,
            resume_after_interrupt: None,
            edit: crate::queue::QueueEdit::Enqueue {
                request: Box::new(crate::queue::PreparedRequest {
                    id: crate::queue::RequestId("req-pending".into()),
                    message_id: "m-pending".into(),
                    spec: pending_spec,
                    enqueue_memory_epoch: None,
                    source: pending_src_blob.reference().clone(),
                    resources: dummy_ref.clone(),
                    required_tools: BTreeSet::new(),
                }),
                placement: crate::queue::Placement::Followup,
            },
        };
        let q_ev3_blob = ContentBlob::json(&q_ev3).unwrap();
        let q_ev3_cid = q_ev3_blob.store(&db).unwrap();

        db.execute(
            "INSERT INTO agent_queue_events(session, revision, id, at, body_content_id) VALUES
             (?1, 1, 'qe-1', 100, ?2), (?1, 2, 'qe-2', 101, ?3), (?1, 3, 'qe-3', 102, ?4)",
            params![session, q_ev1_cid, q_ev2_cid, q_ev3_cid],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_queue_content_pins(session, request, content_id) VALUES
             (?1, 'req-1', ?2), (?1, 'req-1', ?3), (?1, 'req-pending', ?4), (?1, 'req-pending', ?5)",
            params![session, src1_cid, run1_input_cid, pending_src_cid, pending_input_cid],
        )
        .unwrap();
        // Pre-115 queue projection already exists on disk before v115 runs (new rebuild_session
        // intentionally rejects legacy "bot_worker" blobs prior to migration).
        db.execute(
            "INSERT INTO agent_queue_heads(session, revision) VALUES (?1, 3)",
            [session],
        )
        .unwrap();

        // Build Run 1 facts (seq 1: run_admitted, seq 2: step_prepared with projection + steering)
        let seed = seed_prefix_digest(&owner, session).unwrap();
        let f1 = json!({
            "schemaVersion": SCHEMA_VERSION,
            "run": run1,
            "sequence": 1,
            "revision": 1,
            "id": FactId::new(),
            "at": 100,
            "fact": { "kind": "run_admitted", "spec": run1_spec_blob.reference() }
        });
        let f1_blob = ContentBlob::json(&f1).unwrap();
        let f1_cid = f1_blob.store(&db).unwrap();
        let p1 = chain_prefix_digest(&seed, 1, &f1_blob.reference().digest).unwrap();

        let src_cap1 = RequestSource {
            cut: HistoryCut {
                owner: owner.clone(),
                session: session.into(),
                through_sequence: 0,
                digest: seed.clone(),
            },
            current: HistoryCut {
                owner: owner.clone(),
                session: session.into(),
                through_sequence: 1,
                digest: p1.clone(),
            },
            current_revision: 1,
        };
        let src_cap1_blob = ContentBlob::json(&src_cap1).unwrap();
        let src_cap1_cid = src_cap1_blob.store(&db).unwrap();

        let proj1_json = json!({
            "input": run1_input_blob.reference(),
            "botOpenChoicesDigest": "sha256:abc123"
        });
        let proj1_blob = ContentBlob::json(&proj1_json).unwrap();
        let proj1_cid = proj1_blob.store(&db).unwrap();

        let step1 = StepId::new();
        let req1_spec = RequestSpec {
            schema_version: SCHEMA_VERSION,
            step: step1,
            composition: RequestComposition {
                surface: dummy_ref.clone(),
                dynamic_context: Vec::new(),
                tool_catalog_digest:
                    "sha256:0000000000000000000000000000000000000000000000000000000000000000".into(),
                provider_options: None,
                max_output_tokens: None,
            },
            summary_repair_of: None,
            compaction_recovery: None,
            required_tool_choice: false,
            required_tool_fallback_of: None,
            source_capture: src_cap1_blob.reference().clone(),
            source_digest: src_cap1.cut.digest.clone(),
            effective_source_digest: proj1_blob.reference().digest.clone(),
            provenance: dummy_ref.clone(),
            tool_contracts: None,
            projection: Some(proj1_blob.reference().clone()),
            adjudications: Vec::new(),
            steering: vec![src1_blob.reference().clone()],
            request: dummy_ref.clone(),
            protocol: "test".into(),
            protocol_version: 1,
            recovery_contract: dummy_ref.clone(),
            request_contents: Vec::new(),
            accounting: ModelEvidence {
                binding: binding.clone(),
                model_id: "test-model".into(),
                purpose: ModelPurpose::Main,
                quote: None,
            },
        };
        let req1_spec_blob = ContentBlob::json(&req1_spec).unwrap();
        let req1_spec_cid = req1_spec_blob.store(&db).unwrap();
        db.execute(
            "INSERT INTO agent_request_specs(step, run, content_id) VALUES (?1, ?2, ?3)",
            params![step1.to_string(), run1.to_string(), req1_spec_cid],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_content_pins(run, content_id) VALUES (?1, ?2), (?1, ?3), (?1, ?4)",
            params![run1.to_string(), src_cap1_cid, proj1_cid, req1_spec_cid],
        )
        .unwrap();

        let f2 = json!({
            "schemaVersion": SCHEMA_VERSION,
            "run": run1,
            "sequence": 2,
            "revision": 2,
            "id": FactId::new(),
            "at": 101,
            "fact": { "kind": "step_prepared", "step": step1, "request": req1_spec_blob.reference(), "adjudications": [] }
        });
        let f2_blob = ContentBlob::json(&f2).unwrap();
        let f2_cid = f2_blob.store(&db).unwrap();
        let p2 = chain_prefix_digest(&p1, 2, &f2_blob.reference().digest).unwrap();

        // --- Run 2: follow-up Run whose RequestSource freezes Run 1's cut (seq 2) and current (seq 3), plus ContextCompacted ---
        let run2 = RunId::new();
        let run2_input_blob = ContentBlob::json(&RunInput::Message {
            content: MessageInput::from("ordinary follow up".to_owned()),
            request_fingerprint: Some("fp-2".into()),
            source_messages: Vec::new(),
        })
        .unwrap();
        let run2_input_cid = run2_input_blob.store(&db).unwrap();
        let run2_spec = make_run_spec("t-2", "m-2", run2_input_blob.reference().clone());
        let run2_spec_blob = ContentBlob::json(&run2_spec).unwrap();
        let run2_spec_cid = run2_spec_blob.store(&db).unwrap();
        db.execute(
            "INSERT INTO agent_run_specs(run, schema_version, owner, session, spec_content_id) VALUES (?1, 1, ?2, ?3, ?4)",
            params![run2.to_string(), &owner_json, session, run2_spec_cid],
        )
        .unwrap();

        let f3 = json!({
            "schemaVersion": SCHEMA_VERSION,
            "run": run2,
            "sequence": 3,
            "revision": 1,
            "id": FactId::new(),
            "at": 200,
            "fact": { "kind": "run_admitted", "spec": run2_spec_blob.reference() }
        });
        let f3_blob = ContentBlob::json(&f3).unwrap();
        let f3_cid = f3_blob.store(&db).unwrap();
        let p3 = chain_prefix_digest(&p2, 3, &f3_blob.reference().digest).unwrap();

        let src_cap2 = RequestSource {
            cut: HistoryCut {
                owner: owner.clone(),
                session: session.into(),
                through_sequence: 2,
                digest: p2.clone(),
            },
            current: HistoryCut {
                owner: owner.clone(),
                session: session.into(),
                through_sequence: 3,
                digest: p3.clone(),
            },
            current_revision: 1,
        };
        let src_cap2_blob = ContentBlob::json(&src_cap2).unwrap();
        let src_cap2_cid = src_cap2_blob.store(&db).unwrap();

        let step2 = StepId::new();
        let req2_spec = RequestSpec {
            schema_version: SCHEMA_VERSION,
            step: step2,
            composition: req1_spec.composition.clone(),
            summary_repair_of: None,
            compaction_recovery: None,
            required_tool_choice: false,
            required_tool_fallback_of: None,
            source_capture: src_cap2_blob.reference().clone(),
            source_digest: src_cap2.cut.digest.clone(),
            effective_source_digest: src_cap2.current.digest.clone(),
            provenance: dummy_ref.clone(),
            tool_contracts: None,
            projection: None,
            adjudications: Vec::new(),
            steering: Vec::new(),
            request: dummy_ref.clone(),
            protocol: "test".into(),
            protocol_version: 1,
            recovery_contract: dummy_ref.clone(),
            request_contents: Vec::new(),
            accounting: ModelEvidence {
                binding,
                model_id: "test-model".into(),
                purpose: ModelPurpose::Summary,
                quote: None,
            },
        };
        let req2_spec_blob = ContentBlob::json(&req2_spec).unwrap();
        let req2_spec_cid = req2_spec_blob.store(&db).unwrap();
        db.execute(
            "INSERT INTO agent_request_specs(step, run, content_id) VALUES (?1, ?2, ?3)",
            params![step2.to_string(), run2.to_string(), req2_spec_cid],
        )
        .unwrap();

        let f4 = json!({
            "schemaVersion": SCHEMA_VERSION,
            "run": run2,
            "sequence": 4,
            "revision": 2,
            "id": FactId::new(),
            "at": 201,
            "fact": { "kind": "step_prepared", "step": step2, "request": req2_spec_blob.reference(), "adjudications": [] }
        });
        let f4_blob = ContentBlob::json(&f4).unwrap();
        let f4_cid = f4_blob.store(&db).unwrap();
        let p4 = chain_prefix_digest(&p3, 4, &f4_blob.reference().digest).unwrap();

        let compacted = CompactedContext {
            source_capture: src_cap2_blob.reference().clone(),
            checkpoint: ContextCheckpoint {
                mode: CheckpointMode::PreTurn,
                covered_through: 2,
                source_digest: src_cap2.cut.digest.clone(),
                previous_checkpoint_id: None,
                summary: CheckpointContent::Text("summary".into()),
                summary_step_id: step2,
            },
            native: None,
            summary_origin: None,
            memory_projection: None,
            work_facts_delta: None,
        };
        let compacted_blob = ContentBlob::json(&compacted).unwrap();
        let compacted_cid = compacted_blob.store(&db).unwrap();

        let f5 = json!({
            "schemaVersion": SCHEMA_VERSION,
            "run": run2,
            "sequence": 5,
            "revision": 3,
            "id": FactId::new(),
            "at": 202,
            "fact": { "kind": "context_compacted", "baseline": compacted_blob.reference() }
        });
        let f5_blob = ContentBlob::json(&f5).unwrap();
        let f5_cid = f5_blob.store(&db).unwrap();
        let p5 = chain_prefix_digest(&p4, 5, &f5_blob.reference().digest).unwrap();

        db.execute(
            "INSERT INTO agent_content_pins(run, content_id) VALUES (?1, ?2), (?1, ?3), (?1, ?4), (?1, ?5), (?1, ?6)",
            params![run2.to_string(), run2_input_cid, run2_spec_cid, src_cap2_cid, req2_spec_cid, compacted_cid],
        )
        .unwrap();

        db.execute(
            "INSERT INTO agent_facts(run, revision, sequence, id, schema_version, at, body_content_id) VALUES
             (?1, 1, 1, 'f1', 1, 100, ?3), (?1, 2, 2, 'f2', 1, 101, ?4),
             (?2, 1, 3, 'f3', 1, 200, ?5), (?2, 2, 4, 'f4', 1, 201, ?6), (?2, 3, 5, 'f5', 1, 202, ?7)",
            params![run1.to_string(), run2.to_string(), f1_cid, f2_cid, f3_cid, f4_cid, f5_cid],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_session_history(namespace_id, sequence, run, admission_sequence, kind, prefix_digest, tool_start, opening_message, fact_id, result_source) VALUES
             (?1, 1, ?2, 1, 'run_admitted', ?4, 0, 0, 'f1', 0),
             (?1, 2, ?2, 1, 'step_prepared', ?5, 0, 0, 'f2', 0),
             (?1, 3, ?3, 3, 'run_admitted', ?6, 0, 0, 'f3', 0),
             (?1, 4, ?3, 3, 'step_prepared', ?7, 0, 0, 'f4', 0),
             (?1, 5, ?3, 3, 'context_compacted', ?8, 0, 0, 'f5', 0)",
            params![
                ns_id,
                run1.to_string(),
                run2.to_string(),
                &encode_prefix_digest(&p1).unwrap()[..],
                &encode_prefix_digest(&p2).unwrap()[..],
                &encode_prefix_digest(&p3).unwrap()[..],
                &encode_prefix_digest(&p4).unwrap()[..],
                &encode_prefix_digest(&p5).unwrap()[..]
            ],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_recall_heads(owner, session, sequence, digest) VALUES (?1, ?2, 5, ?3)",
            params![&owner_json, session, &p5],
        )
        .unwrap();
        db.execute(
            r#"INSERT INTO agent_recall_messages(namespace_id, sequence, ordinal, run, turn, message, at, role, body, body_encoding, body_bytes, attachments, references_json, references_encoding, fields_json, fields_encoding, origin_json, internal, transcript_visible)
             VALUES (?1, 1, 0, ?2, 't-1', 'm-1', 100, '"user"', X'', 0, 0, '[]', '[]', 0, '[]', 0, '{"kind":"bot_worker","sessionId":"w-9"}', 0, 1)"#,
            params![ns_id, run1.to_string()],
        )
        .unwrap();

        let snap_id = Uuid::new_v4().to_string();
        let snap_manifest = json!({
            "version": 1,
            "id": snap_id,
            "origin": { "kind": "canonical", "cut": { "owner": owner, "session": session, "throughSequence": 5, "digest": p5 } },
            "inventory": null,
            "objects": 0,
            "continuation": { "kind": "unavailable", "reason": "bot" }
        });
        let snap_blob = ContentBlob::json(&snap_manifest).unwrap();
        let snap_cid = snap_blob.store(&db).unwrap();
        db.execute(
            "INSERT INTO agent_history_snapshots(snapshot, owner, session, request_json, manifest_content_id) VALUES (?1, ?2, ?3, '{}', ?4)",
            params![&snap_id, &owner_json, session, snap_cid],
        )
        .unwrap();

        // Run v115 migration!
        let all = combined_all_migrations();
        migration::run(&db, &all).unwrap();

        // --- Assert P0-5: RecoveryRef & contract preserved verbatim; outcome payload upgraded ---
        let (migrated_req_raw, migrated_outcome_cid, migrated_contract_digest): (String, i64, String) = db
            .query_row(
                "SELECT request_json, outcome_content_id, contract_digest FROM application_operations WHERE operation = ?1",
                [op_id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(migrated_contract_digest, old_contract_digest);
        assert_eq!(migrated_req_raw, old_req_str);
        let new_outcome: OperationResult =
            serde_json::from_slice(&read_content_bytes(&db, migrated_outcome_cid).unwrap())
                .unwrap();
        match new_outcome {
            OperationResult::Success { value } => {
                assert_eq!(value["isBaka"], true);
                assert_eq!(value["dismissedBy"], "baka");
                assert_eq!(value["text"], "bot prose stays");
            }
            other => panic!("unexpected outcome {other:?}"),
        }
        let intent_ref_raw: String = db
            .query_row(
                "SELECT reference_json FROM application_intents WHERE operation = ?1",
                [op_id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        let intent_ref: RecoveryRef = serde_json::from_str(&intent_ref_raw).unwrap();
        assert_eq!(intent_ref, old_ref);

        // --- Assert P0-6: agent_session_values untouched byte-for-byte ---
        let sv_cid: i64 = db
            .query_row(
                "SELECT value_content_id FROM agent_session_values WHERE session = 's-user' AND key = 'telegram_profile'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sv_cid, user_store_cid);
        let sv_after: Value =
            serde_json::from_slice(&read_content_bytes(&db, sv_cid).unwrap()).unwrap();
        assert_eq!(sv_after, user_store_val);

        // --- Assert P0-2: Run 1 RunSpec + RunInput deserialize into real production Rust types ---
        let new_run1_spec_cid: i64 = db
            .query_row(
                "SELECT spec_content_id FROM agent_run_specs WHERE run = ?1",
                [run1.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        let migrated_run1_spec: RunSpec =
            serde_json::from_slice(&read_content_bytes(&db, new_run1_spec_cid).unwrap()).unwrap();
        let migrated_run1_input_cid = content_id_by_sha(&db, &migrated_run1_spec.input.digest)
            .unwrap()
            .unwrap();
        let migrated_run1_input: RunInput =
            serde_json::from_slice(&read_content_bytes(&db, migrated_run1_input_cid).unwrap())
                .unwrap();
        match migrated_run1_input {
            RunInput::Message {
                content,
                source_messages,
                ..
            } => {
                assert_eq!(content.text, "user wrote bot_worker and bot/7 in prose");
                assert_eq!(
                    content.quotes.as_ref().unwrap()[0]
                        .source_message_id
                        .as_deref(),
                    Some("baka/7")
                );
                assert_eq!(source_messages.len(), 1);
                assert_eq!(
                    source_messages[0].message.origin,
                    Some(MessageOrigin::BakaWorker {
                        session_id: "w-9".into(),
                        run_id: None
                    })
                );
                assert_eq!(
                    source_messages[0].message.submitted_content_digest,
                    src1_orig_digest
                );
                assert_eq!(
                    source_messages[0]
                        .unprepared_content
                        .quotes
                        .as_ref()
                        .unwrap()[0]
                        .source_message_id
                        .as_deref(),
                    Some("baka/7")
                );
            }
            other => panic!("unexpected RunInput {other:?}"),
        }

        // --- Assert P0-3: Consumed queue request matches migrated RunSpec.input & pending queue request migrated + pinned ---
        let consumed_entry_json: String = db
            .query_row(
                "SELECT entry_json FROM agent_queue_items WHERE session = ?1 AND request = 'req-1'",
                [session],
                |r| r.get(0),
            )
            .unwrap();
        let consumed_entry: crate::queue::QueueEntry =
            serde_json::from_str(&consumed_entry_json).unwrap();
        assert!(
            consumed_entry
                .request
                .matches_run_input(migrated_run1_spec.clone()),
            "consumed queue request must match migrated RunSpec"
        );
        let consumed_src_cid = content_id_by_sha(&db, &consumed_entry.request.source.digest)
            .unwrap()
            .unwrap();
        let consumed_src: RootSourceMessage =
            serde_json::from_slice(&read_content_bytes(&db, consumed_src_cid).unwrap()).unwrap();
        assert_eq!(
            consumed_src.message.origin,
            Some(MessageOrigin::BakaWorker {
                session_id: "w-9".into(),
                run_id: None
            })
        );
        let pinned_consumed: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_queue_content_pins WHERE session = ?1 AND request = 'req-1' AND content_id = ?2)",
                params![session, migrated_run1_input_cid],
                |r| r.get(0),
            )
            .unwrap();
        assert!(pinned_consumed);

        let pending_q = crate::queue::read_queue(&db, session, None).unwrap();
        assert_eq!(pending_q.entries.len(), 1);
        let pending_req = &pending_q.entries[0].request;
        let pending_src_new_cid = content_id_by_sha(&db, &pending_req.source.digest)
            .unwrap()
            .unwrap();
        let pending_src: RootSourceMessage =
            serde_json::from_slice(&read_content_bytes(&db, pending_src_new_cid).unwrap()).unwrap();
        assert_eq!(
            pending_src.message.origin,
            Some(MessageOrigin::BakaWorker {
                session_id: "w-9".into(),
                run_id: None
            })
        );
        assert_eq!(
            pending_src.message.submitted_content_digest,
            pending_orig_digest
        );
        let pending_inp_new_cid = content_id_by_sha(&db, &pending_req.spec.input.digest)
            .unwrap()
            .unwrap();
        let pending_inp: RunInput =
            serde_json::from_slice(&read_content_bytes(&db, pending_inp_new_cid).unwrap()).unwrap();
        match pending_inp {
            RunInput::Message {
                source_messages, ..
            } => {
                assert_eq!(
                    source_messages[0].message.origin,
                    Some(MessageOrigin::BakaWorker {
                        session_id: "w-9".into(),
                        run_id: None
                    })
                );
            }
            other => panic!("unexpected pending RunInput {other:?}"),
        }

        // --- Assert P0-4: Run 1 & Run 2 RequestSource cuts + RequestSpec + CompactedContext validate cleanly! ---
        let new_req1_cid: i64 = db
            .query_row(
                "SELECT content_id FROM agent_request_specs WHERE step = ?1",
                [step1.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        let new_req1: RequestSpec =
            serde_json::from_slice(&read_content_bytes(&db, new_req1_cid).unwrap()).unwrap();
        let new_src1_cap: RequestSource = serde_json::from_slice(
            &read_content_bytes(
                &db,
                content_id_by_sha(&db, &new_req1.source_capture.digest)
                    .unwrap()
                    .unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
        crate::session_history::validate_cut(&db, &owner, session, &new_src1_cap.cut).unwrap();
        crate::session_history::validate_cut(&db, &owner, session, &new_src1_cap.current).unwrap();
        let new_proj1_sha = &new_req1.projection.as_ref().unwrap().digest;
        assert_eq!(&new_req1.effective_source_digest, new_proj1_sha);
        let new_proj1: Value = serde_json::from_slice(
            &read_content_bytes(&db, content_id_by_sha(&db, new_proj1_sha).unwrap().unwrap())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(new_proj1["bakaOpenChoicesDigest"], "sha256:abc123");
        assert!(new_proj1.get("botOpenChoicesDigest").is_none());

        let new_req2_cid: i64 = db
            .query_row(
                "SELECT content_id FROM agent_request_specs WHERE step = ?1",
                [step2.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        let new_req2: RequestSpec =
            serde_json::from_slice(&read_content_bytes(&db, new_req2_cid).unwrap()).unwrap();
        let new_src2_cap: RequestSource = serde_json::from_slice(
            &read_content_bytes(
                &db,
                content_id_by_sha(&db, &new_req2.source_capture.digest)
                    .unwrap()
                    .unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
        crate::session_history::validate_cut(&db, &owner, session, &new_src2_cap.cut).unwrap();
        crate::session_history::validate_cut(&db, &owner, session, &new_src2_cap.current).unwrap();
        assert_eq!(new_req2.source_digest, new_src2_cap.cut.digest);
        assert_eq!(
            new_req2.effective_source_digest,
            new_src2_cap.current.digest
        );
        assert_ne!(new_src2_cap.cut.digest, p2);
        assert_ne!(new_src2_cap.current.digest, p3);

        // Verify CompactedContext matches Run 2's updated sourceCapture and cut digest
        let new_f5_cid: i64 = db
            .query_row(
                "SELECT body_content_id FROM agent_facts WHERE sequence = 5",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let new_f5_val: Value =
            serde_json::from_slice(&read_content_bytes(&db, new_f5_cid).unwrap()).unwrap();
        let new_cc_sha = new_f5_val
            .pointer("/fact/baseline/digest")
            .unwrap()
            .as_str()
            .unwrap();
        let new_cc: CompactedContext = serde_json::from_slice(
            &read_content_bytes(&db, content_id_by_sha(&db, new_cc_sha).unwrap().unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(new_cc.source_capture, new_req2.source_capture);
        assert_eq!(new_cc.checkpoint.source_digest, new_req2.source_digest);

        let stored_p5 = db
            .query_row(
                "SELECT prefix_digest FROM agent_session_history WHERE namespace_id = ?1 AND sequence = 5",
                [ns_id],
                |r| decode_prefix_digest(r.get_ref(0)?),
            )
            .unwrap();
        let recall_digest: String = db
            .query_row(
                "SELECT digest FROM agent_recall_heads WHERE owner = ?1 AND session = ?2",
                params![&owner_json, session],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(recall_digest, stored_p5);
        let new_snap_cid: i64 = db
            .query_row(
                "SELECT manifest_content_id FROM agent_history_snapshots WHERE snapshot = ?1",
                [&snap_id],
                |r| r.get(0),
            )
            .unwrap();
        let new_snap: Value =
            serde_json::from_slice(&read_content_bytes(&db, new_snap_cid).unwrap()).unwrap();
        assert_eq!(new_snap["continuation"]["reason"], "baka");
        assert_eq!(new_snap["origin"]["cut"]["digest"], stored_p5);

        // --- Assert Cold Archive forward causal pass produces the EXACT same tail digest & RequestSource cuts ---
        let mut blobs = vec![
            (
                src1_blob.reference().digest.clone(),
                serde_json::to_vec(&src1_json).unwrap(),
            ),
            (
                run1_input_blob.reference().digest.clone(),
                serde_json::to_vec(&run1_input_json).unwrap(),
            ),
            (
                run1_spec_blob.reference().digest.clone(),
                serde_json::to_vec(&run1_spec).unwrap(),
            ),
            (
                src_cap1_blob.reference().digest.clone(),
                serde_json::to_vec(&src_cap1).unwrap(),
            ),
            (
                proj1_blob.reference().digest.clone(),
                serde_json::to_vec(&proj1_json).unwrap(),
            ),
            (
                req1_spec_blob.reference().digest.clone(),
                serde_json::to_vec(&req1_spec).unwrap(),
            ),
            (
                run2_spec_blob.reference().digest.clone(),
                serde_json::to_vec(&run2_spec).unwrap(),
            ),
            (
                src_cap2_blob.reference().digest.clone(),
                serde_json::to_vec(&src_cap2).unwrap(),
            ),
            (
                req2_spec_blob.reference().digest.clone(),
                serde_json::to_vec(&req2_spec).unwrap(),
            ),
            (
                compacted_blob.reference().digest.clone(),
                serde_json::to_vec(&compacted).unwrap(),
            ),
            (
                f1_blob.reference().digest.clone(),
                serde_json::to_vec(&f1).unwrap(),
            ),
            (
                f2_blob.reference().digest.clone(),
                serde_json::to_vec(&f2).unwrap(),
            ),
            (
                f3_blob.reference().digest.clone(),
                serde_json::to_vec(&f3).unwrap(),
            ),
            (
                f4_blob.reference().digest.clone(),
                serde_json::to_vec(&f4).unwrap(),
            ),
            (
                f5_blob.reference().digest.clone(),
                serde_json::to_vec(&f5).unwrap(),
            ),
        ];
        let fact_blobs = BTreeSet::from([10u32, 11, 12, 13, 14]);
        let req_blobs = BTreeSet::from([5u32, 8]);
        let mut hist_entries = vec![
            (1i64, p1, 10u32),
            (2i64, p2, 11u32),
            (3i64, p3, 12u32),
            (4i64, p4, 13u32),
            (5i64, p5, 14u32),
        ];
        let empty_ext = BTreeSet::new();
        let empty_shas = HashMap::new();
        let migrated = migrate_archive_blobs_and_history(
            &owner_json,
            session,
            &mut blobs,
            ArchiveTypedIndexes {
                fact_blobs: &fact_blobs,
                request_spec_blobs: &req_blobs,
                external_steering_blobs: &empty_ext,
            },
            &empty_shas,
            &mut hist_entries,
        )
        .unwrap()
        .expect("archive should change");
        assert_eq!(
            format!("sha256:{}", hex::encode(migrated.tail_prefix_digest)),
            stored_p5
        );
        let archived_src2: RequestSource = serde_json::from_slice(&blobs[7].1).unwrap();
        assert_eq!(archived_src2.cut.digest, new_src2_cap.cut.digest);
        assert_eq!(archived_src2.current.digest, new_src2_cap.current.digest);
        let archived_cc: CompactedContext = serde_json::from_slice(&blobs[9].1).unwrap();
        assert_eq!(archived_cc.checkpoint.source_digest, new_req2.source_digest);
    }

    fn test_owner() -> RunOwner {
        RunOwner {
            deployment: Uuid::new_v4(),
            namespace: InstanceId(vec![Uuid::new_v4()]),
        }
    }

    fn test_run_spec(
        owner: &RunOwner,
        session: &str,
        turn_id: &str,
        msg_id: &str,
        origin: maka_agent_facts::durable::RunOrigin,
        input: ContentRef,
        dummy: ContentRef,
    ) -> maka_agent_facts::durable::RunSpec {
        use maka_agent_facts::{
            durable::{BackendSpec, Budget, RunSpec, Trigger},
            execution::CollaborationMode,
            language::Language,
        };
        RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: session.into(),
            owner: owner.clone(),
            turn_id: turn_id.into(),
            origin,
            trigger: Trigger::Message {
                message_id: msg_id.into(),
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
            host_capabilities: Default::default(),
            network_approval_ceiling: None,
            filesystem_approval_ceiling: None,
            backend: BackendSpec::Historical {},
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
            system_prompt: dummy.clone(),
            tool_selection: dummy,
            input,
            budget: Budget {
                tokens: None,
                retries: 0,
                deadline: None,
            },
            budget_basis: None,
        }
    }

    #[test]
    fn v115_migrates_external_steering_descriptor_consumed_queue_and_cold_archive() {
        use crate::external_steering::{ExternalSteeringSource, ExternalSteeringSpec};
        use crate::queue::{
            Consume, DeliveryTarget, Event as QueueEvent, Placement as QueuePlacement,
            PreparedRequest, QueueEdit, RequestId,
        };
        use maka_agent_facts::{
            durable::{ExecutionIdentity, ExternalTaskId, Fact, RecordedFact, RunOrigin},
            external_steering::{ExternalSteeringEvent, ExternalSteeringKey},
            input::{DeliveredMessage, MessageInput, QuoteRef, RunInput},
            message::{MessageDisposition, MessageOrigin, Placement, RootSourceMessage},
        };

        let db = Connection::open_in_memory().unwrap();
        maka_event_log::content::register_sql_functions(&db).unwrap();
        db.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        migration::run(&db, &combined_migrations_before_115()).unwrap();

        let owner = test_owner();
        let owner_json = serde_json::to_string(&owner).unwrap();
        let session = "sess-ext-steer";
        db.execute(
            "INSERT INTO agent_namespaces(owner, session) VALUES (?1, ?2)",
            params![&owner_json, session],
        )
        .unwrap();
        let ns_id: i64 = db
            .query_row(
                "SELECT id FROM agent_namespaces WHERE owner = ?1 AND session = ?2",
                params![&owner_json, session],
                |r| r.get(0),
            )
            .unwrap();

        let dummy_blob = ContentBlob::json(&json!({})).unwrap();
        let dummy_cid = dummy_blob.store(&db).unwrap();
        let dummy_ref = dummy_blob.reference().clone();

        let run1 = RunId::new();
        let task_id = ExternalTaskId::new();
        let steering_id = Uuid::new_v4();
        let key = ExternalSteeringKey {
            task: task_id,
            steering: steering_id,
        };
        let req_id = RequestId("req-ext-1".into());

        // Run 1 (external task run)
        let run1_input = RunInput::Message {
            content: MessageInput::from("start external task".to_owned()),
            request_fingerprint: Some("fp-ext-1".into()),
            source_messages: vec![],
        };
        let run1_input_blob = ContentBlob::json(&run1_input).unwrap();
        let run1_input_cid = run1_input_blob.store(&db).unwrap();
        let run1_spec = test_run_spec(
            &owner,
            session,
            "turn-ext-1",
            "msg-start",
            RunOrigin::Local,
            run1_input_blob.reference().clone(),
            dummy_ref.clone(),
        );
        let run1_spec_blob = ContentBlob::json(&run1_spec).unwrap();
        let run1_spec_cid = run1_spec_blob.store(&db).unwrap();
        db.execute(
            "INSERT INTO agent_run_specs(run, schema_version, owner, session, spec_content_id) VALUES (?1, 1, ?2, ?3, ?4)",
            params![run1.to_string(), &owner_json, session, run1_spec_cid],
        )
        .unwrap();

        // Build legacy RootSourceMessage carrying bot_worker + bot/1 quote
        let mut mi = MessageInput::from("steer external task".to_owned());
        mi.quotes = Some(vec![QuoteRef {
            source_message_id: Some("baka/1".into()),
            text: "quoted baka reply".into(),
            label: None,
            source_turn_id: None,
            source_snapshot: None,
            source: None,
            note: None,
            transcript: None,
            is_reply: false,
        }]);
        let orig_digest = mi.content_digest().unwrap();
        let rsm = RootSourceMessage {
            message: DeliveredMessage {
                message_id: "msg-steer-1".into(),
                content: mi.clone(),
                submitted_content_digest: orig_digest,
                origin: Some(MessageOrigin::BakaWorker {
                    session_id: "worker-ext".into(),
                    run_id: None,
                }),
            },
            unprepared_content: mi.clone(),
            submitted_placement: Placement::NextTurn,
            disposition: MessageDisposition::Steering,
            submitted_intent: None,
            from_channel: false,
        };
        let mut src_val = serde_json::to_value(&rsm).unwrap();
        src_val["origin"]["kind"] = json!("bot_worker");
        src_val["content"]["quotes"][0]["sourceMessageId"] = json!("bot/1");
        src_val["unprepared_content"]["quotes"][0]["sourceMessageId"] = json!("bot/1");
        let old_src_blob = ContentBlob::json(&src_val).unwrap();
        let old_src_cid = old_src_blob.store(&db).unwrap();

        let res_blob = ContentBlob::json(&json!([])).unwrap();
        let res_cid = res_blob.store(&db).unwrap();

        let mut agg_val = serde_json::to_value(&mi).unwrap();
        agg_val["quotes"][0]["sourceMessageId"] = json!("bot/1");
        let old_agg_blob = ContentBlob::json(&agg_val).unwrap();
        let old_agg_cid = old_agg_blob.store(&db).unwrap();

        let consume = Consume {
            session: session.into(),
            expected_revision: 1,
            requests: vec![req_id.clone()],
        };
        let old_desc = ExternalSteeringSpec {
            schema_version: SCHEMA_VERSION,
            execution: ExecutionIdentity {
                session_id: session.into(),
                turn_id: "turn-ext-1".into(),
                run_id: run1,
            },
            key,
            consume: consume.clone(),
            sources: vec![ExternalSteeringSource {
                request: req_id.clone(),
                source: old_src_blob.reference().clone(),
                resources: res_blob.reference().clone(),
            }],
            input: old_agg_blob.reference().clone(),
        };
        let old_desc_blob = ContentBlob::json(&old_desc).unwrap();
        let old_desc_cid = old_desc_blob.store(&db).unwrap();

        let steer_spec = test_run_spec(
            &owner,
            session,
            "turn-steer-1",
            "msg-steer-1",
            RunOrigin::Local,
            run1_input_blob.reference().clone(),
            dummy_ref.clone(),
        );
        // Queue events: Enqueue + Consumed (DeliveryTarget::External)
        let enq_event = QueueEvent::Command {
            expected_revision: 0,
            resume_after_interrupt: None,
            edit: QueueEdit::Enqueue {
                request: Box::new(PreparedRequest {
                    id: req_id.clone(),
                    message_id: "msg-steer-1".into(),
                    spec: steer_spec,
                    source: old_src_blob.reference().clone(),
                    resources: res_blob.reference().clone(),
                    required_tools: Default::default(),
                    enqueue_memory_epoch: None,
                }),
                placement: QueuePlacement::Followup,
            },
        };
        let enq_blob = ContentBlob::json(&enq_event).unwrap();
        let enq_cid = enq_blob.store(&db).unwrap();

        let consumed_event = QueueEvent::Consumed {
            cut: consume,
            run: run1,
            target: DeliveryTarget::External {
                task: task_id,
                steering: steering_id,
                descriptor: old_desc_blob.reference().clone(),
            },
        };
        let consumed_blob = ContentBlob::json(&consumed_event).unwrap();
        let consumed_cid = consumed_blob.store(&db).unwrap();

        db.execute(
            "INSERT INTO agent_queue_events(session, revision, id, at, body_content_id) VALUES
             (?1, 1, 'qe-ext-1', 101, ?2), (?1, 2, 'qe-ext-2', 102, ?3)",
            params![session, enq_cid, consumed_cid],
        )
        .unwrap();
        for cid in [old_src_cid, res_cid, run1_input_cid] {
            db.execute(
                "INSERT OR IGNORE INTO agent_queue_content_pins(session, request, content_id) VALUES (?1, ?2, ?3)",
                params![session, req_id.0, cid],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO agent_queue_heads(session, revision) VALUES (?1, 2)",
            [session],
        )
        .unwrap();

        // Facts: RunAdmitted (seq 1) + ExternalSteering Prepared (seq 2)
        let f1_id = FactId::new();
        let f1 = json!({
            "schemaVersion": SCHEMA_VERSION,
            "run": run1,
            "revision": 1,
            "id": f1_id,
            "at": 100,
            "fact": { "kind": "run_admitted", "spec": run1_spec_blob.reference() }
        });
        let f1_blob = ContentBlob::json(&f1).unwrap();
        let f1_cid = f1_blob.store(&db).unwrap();
        let f2_id = FactId::new();
        let f2 = json!({
            "schemaVersion": SCHEMA_VERSION,
            "run": run1,
            "revision": 2,
            "id": f2_id,
            "at": 102,
            "fact": {
                "kind": "external_steering",
                "event": {
                    "kind": "prepared",
                    "key": key,
                    "descriptor": old_desc_blob.reference()
                }
            }
        });
        let f2_blob = ContentBlob::json(&f2).unwrap();
        let f2_cid = f2_blob.store(&db).unwrap();

        let p0 = seed_prefix_digest(&owner, session).unwrap();
        let p1 = chain_prefix_digest(&p0, 1, &f1_blob.reference().digest).unwrap();
        let p2 = chain_prefix_digest(&p1, 2, &f2_blob.reference().digest).unwrap();

        for (seq, rev, fid, kind, cid, p) in [
            (1i64, 1i64, f1_id, "run_admitted", f1_cid, &p1),
            (2i64, 2i64, f2_id, "external_steering", f2_cid, &p2),
        ] {
            db.execute(
                "INSERT INTO agent_facts(run, revision, sequence, id, schema_version, at, body_content_id)
                 VALUES (?1, ?2, ?3, ?4, 1, 100, ?5)",
                params![run1.to_string(), rev, seq, fid.to_string(), cid],
            )
            .unwrap();
            db.execute(
                "INSERT INTO agent_session_history(namespace_id, sequence, run, admission_sequence, kind, prefix_digest, tool_start, opening_message, fact_id, result_source)
                 VALUES (?1, ?2, ?3, 1, ?4, ?5, 0, 0, ?6, 0)",
                params![ns_id, seq, run1.to_string(), kind, encode_prefix_digest(p).unwrap(), fid.to_string()],
            )
            .unwrap();
        }
        for cid in [
            dummy_cid,
            run1_spec_cid,
            run1_input_cid,
            old_src_cid,
            res_cid,
            old_agg_cid,
            old_desc_cid,
            f1_cid,
            f2_cid,
        ] {
            db.execute(
                "INSERT OR IGNORE INTO agent_content_pins(run, content_id) VALUES (?1, ?2)",
                params![run1.to_string(), cid],
            )
            .unwrap();
            db.execute(
                "INSERT OR IGNORE INTO agent_history_content_refs(run, content_id, first_sequence) VALUES (?1, ?2, 1)",
                params![run1.to_string(), cid],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO agent_external_steering(run, steering, task, descriptor_content_id, prepared_fact, admitted_fact)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL)",
            params![
                run1.to_string(),
                steering_id.to_string(),
                task_id.to_string(),
                old_desc_cid,
                f2_id.to_string(),
            ],
        )
        .unwrap();

        // Snapshot blobs before migration to verify cold archive parity as well.
        let mut arch_blobs: Vec<(String, Vec<u8>)> = vec![
            (
                run1_input_blob.reference().digest.clone(),
                serde_json::to_vec(&run1_input).unwrap(),
            ),
            (
                run1_spec_blob.reference().digest.clone(),
                serde_json::to_vec(&run1_spec).unwrap(),
            ),
            (
                old_src_blob.reference().digest.clone(),
                serde_json::to_vec(&src_val).unwrap(),
            ),
            (
                res_blob.reference().digest.clone(),
                serde_json::to_vec(&json!([])).unwrap(),
            ),
            (
                old_agg_blob.reference().digest.clone(),
                serde_json::to_vec(&agg_val).unwrap(),
            ),
            (
                old_desc_blob.reference().digest.clone(),
                serde_json::to_vec(&old_desc).unwrap(),
            ),
            (
                f1_blob.reference().digest.clone(),
                serde_json::to_vec(&f1).unwrap(),
            ),
            (
                f2_blob.reference().digest.clone(),
                serde_json::to_vec(&f2).unwrap(),
            ),
        ];
        let arch_fact_blobs: BTreeSet<u32> = [6, 7].into_iter().collect();
        let arch_ext_blobs: BTreeSet<u32> = [5].into_iter().collect();
        let mut arch_hist = vec![(1i64, p1.clone(), 6u32), (2i64, p2.clone(), 7u32)];

        migration::run(&db, &combined_all_migrations()).unwrap();

        // 1. Live ExternalSteeringSpec must pass production external_steering::read_spec!
        let live_orig = crate::external_steering::read_original(&db, run1, &key).unwrap();
        assert_ne!(live_orig.descriptor, *old_desc_blob.reference());
        let live_spec =
            crate::external_steering::read_spec(&db, run1, &key, &live_orig.descriptor).unwrap();
        assert_ne!(live_spec.sources[0].source, *old_src_blob.reference());

        // 2. Consumed queue event target.descriptor must match live_orig.descriptor!
        let consumed_bytes: Vec<u8> = db
            .query_row(
                "SELECT maka_content_bytes(c.payload, c.encoding)
                 FROM agent_queue_events e JOIN contents c ON c.id = e.body_content_id
                 WHERE e.session = ?1 AND e.revision = 2",
                [session],
                |r| r.get(0),
            )
            .unwrap();
        let consumed_v: Value = serde_json::from_slice(&consumed_bytes).unwrap();
        assert_eq!(
            consumed_v
                .pointer("/target/descriptor/digest")
                .and_then(Value::as_str),
            Some(live_orig.descriptor.digest.as_str())
        );

        // 3. Prepared fact must reference live_orig.descriptor!
        let f2_after_bytes: Vec<u8> = db
            .query_row(
                "SELECT maka_content_bytes(c.payload, c.encoding)
                 FROM agent_facts f JOIN contents c ON c.id = f.body_content_id
                 WHERE f.sequence = 2",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let f2_after: RecordedFact = serde_json::from_slice(&f2_after_bytes).unwrap();
        match f2_after.fact {
            Fact::ExternalSteering {
                event: ExternalSteeringEvent::Prepared { descriptor, .. },
            } => assert_eq!(descriptor, live_orig.descriptor),
            other => panic!("unexpected fact {other:?}"),
        }

        // 4. Cold archive migration must yield the exact same descriptor & tail_prefix_digest!
        let live_tail: String = db
            .query_row(
                "SELECT prefix_digest FROM agent_session_history WHERE namespace_id = ?1 AND sequence = 2",
                [ns_id],
                |r| decode_prefix_digest(r.get_ref(0)?),
            )
            .unwrap();
        let arch_empty_reqs = BTreeSet::new();
        let arch_res = migrate_archive_blobs_and_history(
            &owner_json,
            session,
            &mut arch_blobs,
            ArchiveTypedIndexes {
                fact_blobs: &arch_fact_blobs,
                request_spec_blobs: &arch_empty_reqs,
                external_steering_blobs: &arch_ext_blobs,
            },
            &HashMap::new(),
            &mut arch_hist,
        )
        .unwrap()
        .expect("archive external steering must migrate");
        assert_eq!(
            format!("sha256:{}", hex::encode(arch_res.tail_prefix_digest)),
            live_tail
        );
        assert_eq!(
            arch_res
                .remapped_descriptors
                .get(&old_desc_blob.reference().digest),
            Some(&(
                live_orig.descriptor.digest.clone(),
                live_orig.descriptor.bytes
            ))
        );
    }

    #[test]
    fn v115_migrates_snapshot_manifest_pins_and_adopted_run_so_open_succeeds() {
        use maka_agent_facts::{
            durable::RunOrigin,
            history_snapshot::{
                Continuation, ContinuationRejection, HistoryCut, Manifest, Origin,
                SNAPSHOT_VERSION, SnapshotId,
            },
            input::RunInput,
        };

        let db = Connection::open_in_memory().unwrap();
        maka_event_log::content::register_sql_functions(&db).unwrap();
        db.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        migration::run(&db, &combined_migrations_before_115()).unwrap();

        let owner = test_owner();
        let owner_json = serde_json::to_string(&owner).unwrap();
        let snap_session = "sess-snap-src";
        let adopt_session = "sess-snap-adopt";
        db.execute(
            "INSERT INTO agent_namespaces(owner, session) VALUES (?1, ?2)",
            params![&owner_json, adopt_session],
        )
        .unwrap();
        let adopt_ns_id: i64 = db
            .query_row(
                "SELECT id FROM agent_namespaces WHERE owner = ?1 AND session = ?2",
                params![&owner_json, adopt_session],
                |r| r.get(0),
            )
            .unwrap();

        let dummy_blob = ContentBlob::json(&json!({})).unwrap();
        let dummy_cid = dummy_blob.store(&db).unwrap();
        let dummy_ref = dummy_blob.reference().clone();

        // Build legacy snapshot manifest with Continuation::Unavailable { reason: "bot" }
        let snap_id = SnapshotId::new();
        let mut legacy_manifest = serde_json::to_value(Manifest {
            version: SNAPSHOT_VERSION,
            id: snap_id,
            origin: Origin::Canonical {
                cut: HistoryCut {
                    owner: owner.clone(),
                    session: snap_session.into(),
                    through_sequence: 1,
                    digest: format!("sha256:{}", "a".repeat(64)),
                },
            },
            inventory: None,
            objects: 0,
            continuation: Some(Continuation::Unavailable {
                reason: ContinuationRejection::Baka,
            }),
            loaded_tools: vec![],
            applied_role: None,
        })
        .unwrap();
        legacy_manifest["continuation"]["reason"] = json!("bot");
        let old_manifest_blob = ContentBlob::json(&legacy_manifest).unwrap();
        let old_manifest_cid = old_manifest_blob.store(&db).unwrap();

        db.execute(
            "INSERT INTO agent_history_snapshots(snapshot, owner, session, request_json, manifest_content_id)
             VALUES (?1, ?2, ?3, '{}', ?4)",
            params![snap_id.to_string(), &owner_json, snap_session, old_manifest_cid],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_history_snapshot_pins(snapshot, content_id) VALUES (?1, ?2)",
            params![snap_id.to_string(), old_manifest_cid],
        )
        .unwrap();

        // Adopting Run referencing old_manifest_blob via RunOrigin::Imported & RunInput::HistorySource
        let adopt_run = RunId::new();
        let adopt_input = RunInput::HistorySource {
            source: old_manifest_blob.reference().clone(),
            resume_discovery: false,
        };
        let adopt_input_blob = ContentBlob::json(&adopt_input).unwrap();
        let adopt_input_cid = adopt_input_blob.store(&db).unwrap();
        let adopt_spec = test_run_spec(
            &owner,
            adopt_session,
            "turn-adopt-1",
            "msg-adopt",
            RunOrigin::Imported {
                source: old_manifest_blob.reference().clone(),
            },
            adopt_input_blob.reference().clone(),
            dummy_ref,
        );
        let adopt_spec_blob = ContentBlob::json(&adopt_spec).unwrap();
        let adopt_spec_cid = adopt_spec_blob.store(&db).unwrap();

        let adopt_fact_id = FactId::new();
        let adopt_fact = json!({
            "schemaVersion": SCHEMA_VERSION,
            "run": adopt_run,
            "revision": 1,
            "id": adopt_fact_id,
            "at": 200,
            "fact": { "kind": "run_admitted", "spec": adopt_spec_blob.reference() }
        });
        let adopt_fact_blob = ContentBlob::json(&adopt_fact).unwrap();
        let adopt_fact_cid = adopt_fact_blob.store(&db).unwrap();
        let p0 = seed_prefix_digest(&owner, adopt_session).unwrap();
        let p1 = chain_prefix_digest(&p0, 1, &adopt_fact_blob.reference().digest).unwrap();

        db.execute(
            "INSERT INTO agent_run_specs(run, schema_version, owner, session, spec_content_id) VALUES (?1, 1, ?2, ?3, ?4)",
            params![adopt_run.to_string(), &owner_json, adopt_session, adopt_spec_cid],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_facts(run, revision, sequence, id, schema_version, at, body_content_id)
             VALUES (?1, 1, 1, ?2, 1, 200, ?3)",
            params![adopt_run.to_string(), adopt_fact_id.to_string(), adopt_fact_cid],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_session_history(namespace_id, sequence, run, admission_sequence, kind, prefix_digest, tool_start, opening_message, fact_id, result_source)
             VALUES (?1, 1, ?2, 1, 'run_admitted', ?3, 0, 0, ?4, 0)",
            params![adopt_ns_id, adopt_run.to_string(), encode_prefix_digest(&p1).unwrap(), adopt_fact_id.to_string()],
        )
        .unwrap();
        for cid in [
            dummy_cid,
            old_manifest_cid,
            adopt_input_cid,
            adopt_spec_cid,
            adopt_fact_cid,
        ] {
            db.execute(
                "INSERT OR IGNORE INTO agent_content_pins(run, content_id) VALUES (?1, ?2)",
                params![adopt_run.to_string(), cid],
            )
            .unwrap();
            db.execute(
                "INSERT OR IGNORE INTO agent_history_content_refs(run, content_id, first_sequence) VALUES (?1, ?2, 1)",
                params![adopt_run.to_string(), cid],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO agent_history_snapshot_adoptions(run, snapshot, fact) VALUES (?1, ?2, ?3)",
            params![
                adopt_run.to_string(),
                snap_id.to_string(),
                adopt_fact_id.to_string()
            ],
        )
        .unwrap();

        migration::run(&db, &combined_all_migrations()).unwrap();

        // Actually Open the adopted snapshot through production TransactionSnapshot::open + manifest()!
        let new_cut_digest: String = db
            .query_row(
                "SELECT prefix_digest FROM agent_session_history WHERE namespace_id = ?1 AND sequence = 1",
                [adopt_ns_id],
                |r| decode_prefix_digest(r.get_ref(0)?),
            )
            .unwrap();
        let cut = HistoryCut {
            owner: owner.clone(),
            session: adopt_session.into(),
            through_sequence: 1,
            digest: new_cut_digest,
        };
        let (opened_id, opened_ref, opened_manifest) =
            crate::session_history::snapshot::open_adopted_manifest_for_test(
                &db,
                &owner,
                adopt_session,
                &cut,
                adopt_run,
            )
            .expect("migrated adopted snapshot must Open cleanly");
        assert_eq!(opened_id, snap_id);
        assert_ne!(opened_ref, *old_manifest_blob.reference());
        assert_eq!(
            opened_manifest.continuation,
            Some(Continuation::Unavailable {
                reason: ContinuationRejection::Baka
            })
        );
    }

    #[test]
    fn v115_migrates_frozen_snapshot_adopting_session_and_reopens_after_thaw() {
        use maka_agent_facts::{
            durable::RunOrigin,
            history_snapshot::{
                Continuation, ContinuationRejection, Entry as SnapshotEntry, HistoryCut,
                InventoryPage, Manifest, Origin, SNAPSHOT_VERSION, SnapshotId,
            },
            input::RunInput,
        };

        let db = Connection::open_in_memory().unwrap();
        maka_event_log::content::register_sql_functions(&db).unwrap();
        db.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        migration::run(&db, &combined_migrations_before_115()).unwrap();

        let owner = test_owner();
        let owner_json = serde_json::to_string(&owner).unwrap();
        let src_session = "sess-frozen-snap-src";
        let adopt_session = "sess-frozen-snap-adopt";
        let snap_id = SnapshotId::new();
        let downstream_snap_id = SnapshotId::new();
        let adopt_run = RunId::new();

        let adopt_ns_id = crate::namespace::ensure_id(&db, &owner_json, adopt_session)
            .unwrap()
            .as_i64();

        let dummy_blob = ContentBlob::json(&json!({})).unwrap();
        let dummy_cid = dummy_blob.store(&db).unwrap();
        let dummy_ref = dummy_blob.reference().clone();

        // Snapshot S1 with legacy Continuation::Unavailable { reason: "bot" }.
        let mut old_manifest = serde_json::to_value(Manifest {
            version: SNAPSHOT_VERSION,
            id: snap_id,
            origin: Origin::Canonical {
                cut: HistoryCut {
                    owner: owner.clone(),
                    session: src_session.into(),
                    through_sequence: 1,
                    digest: format!("sha256:{}", "a".repeat(64)),
                },
            },
            inventory: None,
            objects: 0,
            continuation: Some(Continuation::Unavailable {
                reason: ContinuationRejection::Baka,
            }),
            loaded_tools: vec![],
            applied_role: None,
        })
        .unwrap();
        old_manifest["continuation"]["reason"] = json!("bot");
        let old_manifest_blob = ContentBlob::json(&old_manifest).unwrap();
        let old_manifest_cid = old_manifest_blob.store(&db).unwrap();
        db.execute(
            "INSERT INTO agent_history_snapshots(snapshot, owner, session, request_json, manifest_content_id)
             VALUES (?1, ?2, ?3, '{}', ?4)",
            params![snap_id.to_string(), &owner_json, src_session, old_manifest_cid],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_history_snapshot_pins(snapshot, content_id) VALUES (?1, ?2)",
            params![snap_id.to_string(), old_manifest_cid],
        )
        .unwrap();

        // Adopting session with Run adopting S1.
        let adopt_input = RunInput::HistorySource {
            source: old_manifest_blob.reference().clone(),
            resume_discovery: false,
        };
        let adopt_input_blob = ContentBlob::json(&adopt_input).unwrap();
        let adopt_input_cid = adopt_input_blob.store(&db).unwrap();
        let adopt_spec = test_run_spec(
            &owner,
            adopt_session,
            "turn-frozen-adopt-1",
            "msg-frozen-adopt",
            RunOrigin::Imported {
                source: old_manifest_blob.reference().clone(),
            },
            adopt_input_blob.reference().clone(),
            dummy_ref.clone(),
        );
        let adopt_spec_blob = ContentBlob::json(&adopt_spec).unwrap();
        let adopt_spec_cid = adopt_spec_blob.store(&db).unwrap();

        let adopt_fact_id = FactId::new();
        let adopt_fact = json!({
            "schemaVersion": SCHEMA_VERSION,
            "run": adopt_run,
            "revision": 1,
            "id": adopt_fact_id,
            "at": 200,
            "fact": { "kind": "run_admitted", "spec": adopt_spec_blob.reference() }
        });
        let adopt_fact_blob = ContentBlob::json(&adopt_fact).unwrap();
        let adopt_fact_cid = adopt_fact_blob.store(&db).unwrap();

        // Add a second fact at sequence = 2 so tail_sequence is 2 and sequence = 1 is non-tail.
        let tail_fact_id = FactId::new();
        let tail_fact = json!({
            "schemaVersion": SCHEMA_VERSION,
            "run": adopt_run,
            "revision": 2,
            "id": tail_fact_id,
            "at": 210,
            "fact": { "kind": "run_terminated", "terminal": "completed", "diagnostic": null }
        });
        let tail_fact_blob = ContentBlob::json(&tail_fact).unwrap();
        let tail_fact_cid = tail_fact_blob.store(&db).unwrap();

        let p0 = seed_prefix_digest(&owner, adopt_session).unwrap();
        let p1 = chain_prefix_digest(&p0, 1, &adopt_fact_blob.reference().digest).unwrap();
        let p2 = chain_prefix_digest(&p1, 2, &tail_fact_blob.reference().digest).unwrap();

        db.execute(
            "INSERT INTO agent_run_specs(run, schema_version, owner, session, spec_content_id) VALUES (?1, 1, ?2, ?3, ?4)",
            params![adopt_run.to_string(), &owner_json, adopt_session, adopt_spec_cid],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_facts(run, revision, sequence, id, schema_version, at, body_content_id)
             VALUES (?1, 1, 1, ?2, 1, 200, ?3)",
            params![adopt_run.to_string(), adopt_fact_id.to_string(), adopt_fact_cid],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_facts(run, revision, sequence, id, schema_version, at, body_content_id)
             VALUES (?1, 2, 2, ?2, 1, 210, ?3)",
            params![adopt_run.to_string(), tail_fact_id.to_string(), tail_fact_cid],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_session_history(namespace_id, sequence, run, admission_sequence, kind, prefix_digest, tool_start, opening_message, fact_id, result_source)
             VALUES (?1, 1, ?2, 1, 'run_admitted', ?3, 0, 0, ?4, 0)",
            params![adopt_ns_id, adopt_run.to_string(), encode_prefix_digest(&p1).unwrap(), adopt_fact_id.to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_session_history(namespace_id, sequence, run, admission_sequence, kind, prefix_digest, tool_start, opening_message, fact_id, result_source)
             VALUES (?1, 2, ?2, 1, 'run_terminated', ?3, 0, 0, ?4, 0)",
            params![adopt_ns_id, adopt_run.to_string(), encode_prefix_digest(&p2).unwrap(), tail_fact_id.to_string()],
        )
        .unwrap();
        for cid in [
            dummy_cid,
            old_manifest_cid,
            adopt_input_cid,
            adopt_spec_cid,
            adopt_fact_cid,
            tail_fact_cid,
        ] {
            db.execute(
                "INSERT OR IGNORE INTO agent_content_pins(run, content_id) VALUES (?1, ?2)",
                params![adopt_run.to_string(), cid],
            )
            .unwrap();
            db.execute(
                "INSERT OR IGNORE INTO agent_history_content_refs(run, content_id, first_sequence) VALUES (?1, ?2, 1)",
                params![adopt_run.to_string(), cid],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO agent_history_snapshot_adoptions(run, snapshot, fact) VALUES (?1, ?2, ?3)",
            params![
                adopt_run.to_string(),
                snap_id.to_string(),
                adopt_fact_id.to_string()
            ],
        )
        .unwrap();

        // Downstream snapshot S2 taken from adopt_session's NON-TAIL cut (through_sequence = 1
        // while archive tail_sequence = 2) with a non-empty inventory page.
        let downstream_entries = vec![
            SnapshotEntry::Run {
                run: adopt_run,
                admission_sequence: 1,
                spec: adopt_spec_blob.reference().clone(),
                admission: adopt_fact_blob.reference().clone(),
            },
            SnapshotEntry::Fact {
                run: adopt_run,
                sequence: 1,
                admission_sequence: 1,
                revision: 1,
                step: None,
                attempt: None,
                tool_use_id: None,
                id: adopt_fact_id,
                body: adopt_fact_blob.reference().clone(),
            },
        ];
        let downstream_page = InventoryPage {
            previous: None,
            entries: downstream_entries.clone(),
        };
        let downstream_page_blob = ContentBlob::json(&downstream_page).unwrap();
        let downstream_page_cid = downstream_page_blob.store(&db).unwrap();
        let downstream_manifest = Manifest {
            version: SNAPSHOT_VERSION,
            id: downstream_snap_id,
            origin: Origin::Canonical {
                cut: HistoryCut {
                    owner: owner.clone(),
                    session: adopt_session.into(),
                    through_sequence: 1,
                    digest: p1.clone(),
                },
            },
            inventory: Some(downstream_page_blob.reference().clone()),
            objects: 2,
            continuation: None,
            loaded_tools: vec![],
            applied_role: None,
        };
        let downstream_manifest_blob = ContentBlob::json(&downstream_manifest).unwrap();
        let downstream_manifest_cid = downstream_manifest_blob.store(&db).unwrap();
        db.execute(
            "INSERT INTO agent_history_snapshots(snapshot, owner, session, request_json, manifest_content_id)
             VALUES (?1, ?2, ?3, '{}', ?4)",
            params![
                downstream_snap_id.to_string(),
                &owner_json,
                adopt_session,
                downstream_manifest_cid
            ],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_history_snapshot_inventory_pages(snapshot, first_ordinal, content_id)
             VALUES (?1, 0, ?2)",
            params![downstream_snap_id.to_string(), downstream_page_cid],
        )
        .unwrap();
        for (ordinal, entry) in downstream_entries.iter().enumerate() {
            let (kind, seq) = match entry {
                SnapshotEntry::Run { .. } => ("run", None),
                SnapshotEntry::Fact { sequence, .. } => ("fact", Some(*sequence as i64)),
                _ => unreachable!(),
            };
            db.execute(
                "INSERT INTO agent_history_snapshot_entries(snapshot, ordinal, kind, run, sequence, position, entry_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6)",
                params![
                    downstream_snap_id.to_string(),
                    ordinal as i64,
                    kind,
                    adopt_run.to_string(),
                    seq,
                    serde_json::to_string(entry).unwrap()
                ],
            )
            .unwrap();
        }
        for cid in [
            downstream_manifest_cid,
            downstream_page_cid,
            old_manifest_cid,
            adopt_input_cid,
            adopt_spec_cid,
            adopt_fact_cid,
        ] {
            db.execute(
                "INSERT OR IGNORE INTO agent_history_snapshot_pins(snapshot, content_id) VALUES (?1, ?2)",
                params![downstream_snap_id.to_string(), cid],
            )
            .unwrap();
        }
        for cid in [
            old_manifest_cid,
            adopt_input_cid,
            adopt_spec_cid,
            adopt_fact_cid,
        ] {
            db.execute(
                "INSERT OR IGNORE INTO agent_history_snapshot_run_refs(snapshot, run, content_id) VALUES (?1, ?2, ?3)",
                params![downstream_snap_id.to_string(), adopt_run.to_string(), cid],
            )
            .unwrap();
        }

        // Freeze adopt_session into agent_session_archives (moves adoptions out of hot table,
        // leaving hot agent_run_specs behind).
        let outcome = crate::cold_archive::freeze_session_v1_for_test(
            &db,
            &owner_json,
            adopt_session,
            1_000_000,
        )
        .unwrap();
        assert!(
            matches!(outcome, crate::cold_archive::FreezeOutcome::Frozen { .. }),
            "expected adopt_session to freeze, got {outcome:?}"
        );
        let hot_adoptions_before: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM agent_history_snapshot_adoptions WHERE run = ?1",
                [adopt_run.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(hot_adoptions_before, 0);

        // Run v115 migration while adopt_session is frozen.
        migration::run(&db, &combined_all_migrations()).unwrap();

        // Hot agent_run_specs.spec_content_id must have been synced to the migrated RunSpec.
        let synced_spec_cid: i64 = db
            .query_row(
                "SELECT spec_content_id FROM agent_run_specs WHERE run = ?1",
                [adopt_run.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_ne!(
            synced_spec_cid, adopt_spec_cid,
            "hot agent_run_specs.spec_content_id must be updated when frozen RunSpec migrates"
        );

        // Thaw adopt_session and verify TransactionSnapshot::open + history read succeed.
        crate::cold_archive::thaw_archive_for_test(&db, &owner_json, adopt_session).unwrap();
        let hot_adoptions_after: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM agent_history_snapshot_adoptions WHERE run = ?1",
                [adopt_run.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(hot_adoptions_after, 1);

        let new_p1_digest: String = db
            .query_row(
                "SELECT prefix_digest FROM agent_session_history WHERE namespace_id = ?1 AND sequence = 1",
                [adopt_ns_id],
                |r| decode_prefix_digest(r.get_ref(0)?),
            )
            .unwrap();
        let new_p2_digest: String = db
            .query_row(
                "SELECT prefix_digest FROM agent_session_history WHERE namespace_id = ?1 AND sequence = 2",
                [adopt_ns_id],
                |r| decode_prefix_digest(r.get_ref(0)?),
            )
            .unwrap();
        assert_ne!(new_p1_digest, p1);
        assert_ne!(new_p2_digest, p2);
        assert_ne!(new_p1_digest, new_p2_digest);

        let cut = HistoryCut {
            owner: owner.clone(),
            session: adopt_session.into(),
            through_sequence: 2,
            digest: new_p2_digest.clone(),
        };
        let (opened_id, opened_ref, opened_manifest) =
            crate::session_history::snapshot::open_adopted_manifest_for_test(
                &db,
                &owner,
                adopt_session,
                &cut,
                adopt_run,
            )
            .expect("frozen adopting session must Open adopted snapshot cleanly after thaw");
        assert_eq!(opened_id, snap_id);
        assert_ne!(opened_ref, *old_manifest_blob.reference());
        assert_eq!(
            opened_manifest.continuation,
            Some(Continuation::Unavailable {
                reason: ContinuationRejection::Baka
            })
        );

        // Downstream snapshot S2 referencing adopt_session's NON-TAIL sequence 1 cut and
        // non-empty inventory must converge to new_p1_digest and updated spec/admission refs.
        let downstream_new_cid: i64 = db
            .query_row(
                "SELECT manifest_content_id FROM agent_history_snapshots WHERE snapshot = ?1",
                [downstream_snap_id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        let downstream_new_bytes = read_content_bytes(&db, downstream_new_cid).unwrap();
        let downstream_parsed: Manifest = serde_json::from_slice(&downstream_new_bytes).unwrap();
        match downstream_parsed.origin {
            Origin::Canonical { cut } => {
                assert_eq!(cut.through_sequence, 1);
                assert_eq!(cut.digest, new_p1_digest);
            }
            other => panic!("expected canonical downstream manifest origin, got {other:?}"),
        }
        let new_inv_ref = downstream_parsed
            .inventory
            .expect("downstream snapshot must retain non-empty inventory");
        assert_ne!(
            new_inv_ref,
            *downstream_page_blob.reference(),
            "downstream snapshot inventory page ref must update when Run/Fact entries migrate"
        );
        let new_inv_cid = content_id_by_sha(&db, &new_inv_ref.digest)
            .unwrap()
            .expect("migrated downstream inventory page must exist in contents");
        let new_inv_page: InventoryPage =
            serde_json::from_slice(&read_content_bytes(&db, new_inv_cid).unwrap()).unwrap();
        let synced_spec_sha = content_sha_by_id(&db, synced_spec_cid).unwrap().unwrap();
        match &new_inv_page.entries[0] {
            SnapshotEntry::Run {
                spec, admission, ..
            } => {
                assert_eq!(spec.digest, synced_spec_sha);
                assert_ne!(admission.digest, adopt_fact_blob.reference().digest);
            }
            other => panic!("expected SnapshotEntry::Run at ordinal 0, got {other:?}"),
        }

        // Verify thawed content pins point to the migrated spec & manifest, and DB integrity holds.
        let new_manifest_cid: i64 = db
            .query_row(
                "SELECT manifest_content_id FROM agent_history_snapshots WHERE snapshot = ?1",
                [snap_id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        let has_new_spec_pin: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_content_pins WHERE run = ?1 AND content_id = ?2)",
                params![adopt_run.to_string(), synced_spec_cid],
                |r| r.get(0),
            )
            .unwrap();
        let has_new_manifest_pin: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_content_pins WHERE run = ?1 AND content_id = ?2)",
                params![adopt_run.to_string(), new_manifest_cid],
                |r| r.get(0),
            )
            .unwrap();
        assert!(has_new_spec_pin, "thawed run must pin migrated RunSpec");
        assert!(
            has_new_manifest_pin,
            "thawed run must pin migrated adopted manifest"
        );
        let fk_issues: i64 = db
            .prepare("PRAGMA foreign_key_check")
            .unwrap()
            .query_map([], |_| Ok(1i64))
            .unwrap()
            .count() as i64;
        assert_eq!(fk_issues, 0);
        let integrity: String = db
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(integrity, "ok");
    }

    #[test]
    fn v115_cold_archive_typed_traversal_preserves_cell_session_value_bytes() {
        use maka_agent_facts::{
            cells::{CellEvent, CellId},
            durable::RunOrigin,
            input::{DeliveredMessage, MessageInput, RunInput},
            message::{MessageDisposition, MessageOrigin, Placement, RootSourceMessage},
        };

        let owner = test_owner();
        let owner_json = serde_json::to_string(&owner).unwrap();
        let session = "sess-cold-cell";
        let run1 = RunId::new();

        let dummy_bytes = serde_json::to_vec(&json!({})).unwrap();
        let dummy_ref = ContentRef {
            digest: format!("sha256:{}", hex::encode(Sha256::digest(&dummy_bytes))),
            bytes: dummy_bytes.len() as u64,
        };

        // 1. Real RunInput with legacy bot_worker
        let mi = MessageInput::from("wake".to_owned());
        let orig_digest = mi.content_digest().unwrap();
        let mut legacy_input = serde_json::to_value(RunInput::Message {
            content: mi.clone(),
            request_fingerprint: Some("fp-cell-1".into()),
            source_messages: vec![RootSourceMessage {
                message: DeliveredMessage {
                    message_id: "m-1".into(),
                    origin: Some(MessageOrigin::BakaWorker {
                        session_id: "w-1".into(),
                        run_id: None,
                    }),
                    content: mi.clone(),
                    submitted_content_digest: orig_digest,
                },
                unprepared_content: mi,
                submitted_placement: Placement::NextTurn,
                disposition: MessageDisposition::TurnStarted,
                submitted_intent: None,
                from_channel: false,
            }],
        })
        .unwrap();
        legacy_input["source_messages"][0]["origin"]["kind"] = json!("bot_worker");
        let input_bytes = serde_json::to_vec(&legacy_input).unwrap();
        let input_ref = ContentRef {
            digest: format!("sha256:{}", hex::encode(Sha256::digest(&input_bytes))),
            bytes: input_bytes.len() as u64,
        };
        let run_spec = test_run_spec(
            &owner,
            session,
            "turn-cell-1",
            "m-1",
            RunOrigin::Local,
            input_ref.clone(),
            dummy_ref,
        );
        let spec_bytes = serde_json::to_vec(&run_spec).unwrap();
        let spec_ref = ContentRef {
            digest: format!("sha256:{}", hex::encode(Sha256::digest(&spec_bytes))),
            bytes: spec_bytes.len() as u64,
        };

        // 2. User Code Mode store("sample", { message_id, content, origin: { kind: "bot_worker", ... } })
        //    Deliberately mimics RootSourceMessage shape to verify typed traversal NEVER touches it!
        let user_cell_val = json!({
            "message_id": "user-telegram-1",
            "content": { "text": "hello", "quotes": [{ "sourceMessageId": "bot/99", "text": "keep" }] },
            "origin": { "kind": "bot_worker", "session_id": "tg-user" }
        });
        let user_cell_bytes = serde_json::to_vec(&user_cell_val).unwrap();
        let user_cell_ref = ContentRef {
            digest: format!("sha256:{}", hex::encode(Sha256::digest(&user_cell_bytes))),
            bytes: user_cell_bytes.len() as u64,
        };

        let f1 = json!({
            "schemaVersion": SCHEMA_VERSION,
            "run": run1,
            "revision": 1,
            "id": FactId::new(),
            "at": 10,
            "fact": { "kind": "run_admitted", "spec": spec_ref }
        });
        let f1_bytes = serde_json::to_vec(&f1).unwrap();
        let f1_sha = format!("sha256:{}", hex::encode(Sha256::digest(&f1_bytes)));

        let f2 = json!({
            "schemaVersion": SCHEMA_VERSION,
            "run": run1,
            "sequence": 2,
            "revision": 2,
            "id": FactId::new(),
            "at": 20,
            "fact": {
                "kind": "cell",
                "event": CellEvent::SessionValuePublished {
                    cell: CellId::new(),
                    key: "sample".into(),
                    value: user_cell_ref.clone(),
                }
            }
        });
        let f2_bytes = serde_json::to_vec(&f2).unwrap();
        let f2_sha = format!("sha256:{}", hex::encode(Sha256::digest(&f2_bytes)));

        let p0 = seed_prefix_digest(&owner, session).unwrap();
        let p1 = chain_prefix_digest(&p0, 1, &f1_sha).unwrap();
        let p2 = chain_prefix_digest(&p1, 2, &f2_sha).unwrap();

        let mut blobs: Vec<(String, Vec<u8>)> = vec![
            (input_ref.digest.clone(), input_bytes.clone()),
            (spec_ref.digest.clone(), spec_bytes.clone()),
            (user_cell_ref.digest.clone(), user_cell_bytes.clone()),
            (f1_sha.clone(), f1_bytes),
            (f2_sha.clone(), f2_bytes.clone()),
        ];
        let fact_blobs: BTreeSet<u32> = [3, 4].into_iter().collect();
        let mut hist_entries = vec![(1i64, p1, 3u32), (2i64, p2, 4u32)];

        let empty_set = BTreeSet::new();
        let migrated = migrate_archive_blobs_and_history(
            &owner_json,
            session,
            &mut blobs,
            ArchiveTypedIndexes {
                fact_blobs: &fact_blobs,
                request_spec_blobs: &empty_set,
                external_steering_blobs: &empty_set,
            },
            &HashMap::new(),
            &mut hist_entries,
        )
        .unwrap();
        assert!(migrated.is_some());

        // RunInput MUST migrate bot_worker -> baka_worker
        let migrated_input: RunInput = serde_json::from_slice(&blobs[0].1).unwrap();
        match migrated_input {
            RunInput::Message {
                source_messages, ..
            } => {
                assert!(matches!(
                    source_messages[0].message.origin,
                    Some(MessageOrigin::BakaWorker { .. })
                ));
            }
            other => panic!("unexpected RunInput {other:?}"),
        }

        // User Code Mode store("sample", ...) blob MUST remain byte-for-byte identical,
        // and Fact::Cell SessionValuePublished MUST still reference the exact original digest!
        assert_eq!(blobs[2].0, user_cell_ref.digest);
        assert_eq!(blobs[2].1, user_cell_bytes);
        assert_eq!(blobs[4].0, f2_sha);
        assert_eq!(blobs[4].1, f2_bytes);
    }

    #[test]
    fn migrate_v115_normalizes_legacy_excluded_queue_admission_consistent_with_history() {
        use maka_agent_facts::{
            durable::{BackendSpec, Budget, RunOrigin, RunOwner, RunSpec, SCHEMA_VERSION, Trigger},
            execution::CollaborationMode,
            input::{DeliveredMessage, MessageInput, RunInput},
            language::Language,
            memory::MemoryAdmission,
            message::{MessageDisposition, MessageOrigin, Placement, RootSourceMessage},
        };

        let db = setup_pre_115_db();
        let owner = RunOwner {
            deployment: Uuid::new_v4(),
            namespace: serde_json::from_value(json!([Uuid::new_v4()])).unwrap(),
        };
        let session = "s-legacy-excluded-v115";
        let dummy_blob = ContentBlob::json(&json!({})).unwrap();
        let dummy_ref = dummy_blob.reference().clone();
        let _ = dummy_blob.store(&db).unwrap();

        let make_pending_event = |req_id: &str, msg_id: &str, admission_in_body: &str| {
            let content = MessageInput::from(format!("pending {req_id}"));
            let digest = content.content_digest().unwrap();
            let rsm = RootSourceMessage {
                message: DeliveredMessage {
                    message_id: msg_id.into(),
                    content: content.clone(),
                    submitted_content_digest: digest,
                    origin: Some(MessageOrigin::BakaWorker {
                        session_id: "w-1".into(),
                        run_id: None,
                    }),
                },
                unprepared_content: content.clone(),
                submitted_placement: Placement::NextTurn,
                disposition: MessageDisposition::TurnStarted,
                submitted_intent: None,
                from_channel: false,
            };
            let mut src_json = serde_json::to_value(&rsm).unwrap();
            src_json["origin"]["kind"] = json!("bot_worker");
            let src_blob = ContentBlob::json(&src_json).unwrap();
            let src_cid = src_blob.store(&db).unwrap();

            let mut inp_json = serde_json::to_value(RunInput::Message {
                content,
                request_fingerprint: Some(format!("fp-{req_id}")),
                source_messages: Vec::new(),
            })
            .unwrap();
            inp_json["source_messages"] = json!([src_json]);
            let inp_blob = ContentBlob::json(&inp_json).unwrap();
            let inp_cid = inp_blob.store(&db).unwrap();

            let spec = RunSpec {
                schema_version: SCHEMA_VERSION,
                session_id: session.into(),
                owner: owner.clone(),
                turn_id: format!("t-{req_id}"),
                origin: RunOrigin::Local,
                trigger: Trigger::Message {
                    message_id: msg_id.into(),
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
                host_capabilities: Default::default(),
                network_approval_ceiling: None,
                filesystem_approval_ceiling: None,
                backend: BackendSpec::Historical {},
                collaboration: CollaborationMode::Agent,
                language: Language::EN,
                tool_discovery: false,
                allowed_tools: None,
                mcp_revision: None,
                compaction_prompt: None,
                memory_projection: None,
                work_facts_delta: None,
                memory_admission: MemoryAdmission::Disabled,
                automatic_memory_epoch: None,
                system_prompt: dummy_ref.clone(),
                tool_selection: dummy_ref.clone(),
                input: inp_blob.reference().clone(),
                budget: Budget {
                    tokens: None,
                    retries: 0,
                    deadline: None,
                },
                budget_basis: None,
            };
            let ev = crate::queue::Event::Command {
                expected_revision: 0,
                resume_after_interrupt: None,
                edit: crate::queue::QueueEdit::Enqueue {
                    request: Box::new(crate::queue::PreparedRequest {
                        id: crate::queue::RequestId(req_id.into()),
                        message_id: msg_id.into(),
                        spec,
                        enqueue_memory_epoch: None,
                        source: src_blob.reference().clone(),
                        resources: dummy_ref.clone(),
                        required_tools: BTreeSet::new(),
                    }),
                    placement: crate::queue::Placement::Followup,
                },
            };
            let mut ev_json = serde_json::to_value(&ev).unwrap();
            ev_json["edit"]["request"]["spec"]["memoryAdmission"] = json!(admission_in_body);
            let ev_blob = ContentBlob::json(&ev_json).unwrap();
            let ev_cid = ev_blob.store(&db).unwrap();
            (ev_cid, src_cid, inp_cid)
        };

        // Case 1: memoryAdmission='excluded' inside body JSON, column NULL.
        let (ev1_cid, src1_cid, inp1_cid) =
            make_pending_event("req-excluded-body", "m-excluded-body", "excluded");
        // Case 2: memory_admission='excluded' override column (from v57), body has 'enabled'.
        let (ev2_cid, src2_cid, inp2_cid) =
            make_pending_event("req-excluded-col", "m-excluded-col", "enabled");

        db.execute(
            "INSERT INTO agent_queue_events(session, revision, id, at, body_content_id, memory_admission)
             VALUES (?1, 1, 'qe-1', 100, ?2, NULL), (?1, 2, 'qe-2', 101, ?3, 'excluded')",
            params![session, ev1_cid, ev2_cid],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_queue_content_pins(session, request, content_id) VALUES
             (?1, 'req-excluded-body', ?2), (?1, 'req-excluded-body', ?3),
             (?1, 'req-excluded-col', ?4), (?1, 'req-excluded-col', ?5)",
            params![session, src1_cid, inp1_cid, src2_cid, inp2_cid],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_queue_heads(session, revision) VALUES (?1, 2)",
            [session],
        )
        .unwrap();

        migrate(&db).expect("v115 migration with legacy excluded queue entries must succeed");

        // Exact consistency invariant from upgrade_compat.rs.
        let inconsistent: i64 = db
            .query_row(
                "WITH pending AS (
                   SELECT session,request,coalesce(entry_json->>'$.request.spec.memoryAdmission','unknown') AS admission
                   FROM agent_queue_items WHERE state='pending'
                 ), last_edit AS (
                   SELECT p.session,p.request,max(e.revision) AS revision
                   FROM (SELECT DISTINCT session FROM pending) affected
                   CROSS JOIN agent_queue_events e ON e.session=affected.session
                   CROSS JOIN contents b ON b.id=e.body_content_id
                   CROSS JOIN pending p ON p.session=e.session AND p.request=maka_content_text(b.payload,b.encoding)->>'$.edit.request.id'
                   WHERE maka_content_text(b.payload,b.encoding)->>'$.kind'='command'
                     AND maka_content_text(b.payload,b.encoding)->>'$.edit.kind' IN ('enqueue','update')
                   GROUP BY p.session,p.request
                 )
                 SELECT count(*) FROM pending p LEFT JOIN last_edit l USING(session,request)
                 LEFT JOIN agent_queue_events e ON e.session=l.session AND e.revision=l.revision
                 LEFT JOIN contents b ON b.id=e.body_content_id
                 WHERE l.revision IS NULL OR p.admission IS NOT coalesce(
                   e.memory_admission,maka_content_text(b.payload,b.encoding)->>'$.edit.request.spec.memoryAdmission','unknown')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            inconsistent, 0,
            "rebuilt queue admission must match queue history"
        );

        let snapshot = crate::queue::read_queue(&db, session, None).unwrap();
        assert_eq!(snapshot.entries.len(), 2);
        for item in &snapshot.entries {
            assert_eq!(
                item.request.spec.memory_admission,
                MemoryAdmission::Disabled
            );
        }
    }
}
