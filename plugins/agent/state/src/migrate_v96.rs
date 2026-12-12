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

use maka_agent_facts::{artifact::content_digest, attachment::normalize_media_mime};
use maka_event_log::{StoreError, content};
use rusqlite::{Connection, params};
use serde_json::Value;
use std::collections::HashMap;

pub(crate) fn migrate_media_kinds(c: &Connection) -> Result<(), StoreError> {
    migrate_agent_artifacts(c)?;
    migrate_queue_items(c)?;
    let mut remapped: HashMap<i64, i64> = HashMap::new();
    migrate_content_column(
        c,
        "agent_session_artifact_registrations",
        "body_content_id",
        &mut remapped,
    )?;
    migrate_content_column(c, "agent_facts", "body_content_id", &mut remapped)?;
    migrate_content_column(c, "agent_queue_events", "body_content_id", &mut remapped)?;
    migrate_content_column(
        c,
        "agent_standalone_cell_events",
        "body_content_id",
        &mut remapped,
    )?;
    migrate_content_column(c, "agent_run_specs", "spec_content_id", &mut remapped)?;
    migrate_content_column(c, "agent_request_specs", "content_id", &mut remapped)?;
    crate::cold_archive::migrate_archive_blobs(c, &mut rewrite_json_bytes)?;
    Ok(())
}

fn has_audio_or_video_marker(bytes: &[u8]) -> bool {
    bytes
        .windows(6)
        .any(|w| w.eq_ignore_ascii_case(b"audio/") || w.eq_ignore_ascii_case(b"video/"))
}

fn rewrite_media_kinds(value: &mut Value) -> bool {
    match value {
        Value::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= rewrite_media_kinds(item);
            }
            changed
        }
        Value::Object(map) => {
            let mut changed = false;
            if let Some(mime) = map.get("mimeType").and_then(Value::as_str)
                && let Some(kind) = map.get("kind").and_then(Value::as_str)
            {
                let normalized = normalize_media_mime(mime);
                let target = if normalized.starts_with("audio/") {
                    Some("audio")
                } else if normalized.starts_with("video/") {
                    Some("video")
                } else {
                    None
                };
                if let Some(target) = target {
                    let is_artifact = kind == "file"
                        && map.contains_key("sizeBytes")
                        && map.contains_key("source");
                    let is_attachment_ref = kind == "other"
                        && map.get("ref").is_some_and(Value::is_object)
                        && map.contains_key("bytes");
                    if is_artifact || is_attachment_ref {
                        map.insert("kind".to_owned(), Value::String(target.to_owned()));
                        changed = true;
                    }
                }
            }
            for child in map.values_mut() {
                changed |= rewrite_media_kinds(child);
            }
            changed
        }
        _ => false,
    }
}

fn rewrite_json_bytes(raw: &[u8]) -> Option<Vec<u8>> {
    if !has_audio_or_video_marker(raw) {
        return None;
    }
    let mut parsed: Value = serde_json::from_slice(raw).ok()?;
    if !rewrite_media_kinds(&mut parsed) {
        return None;
    }
    serde_json::to_vec(&parsed).ok()
}

fn migrate_agent_artifacts(c: &Connection) -> Result<(), StoreError> {
    let rows: Vec<(String, String, String)> = {
        let mut stmt = c.prepare(
            "SELECT session, artifact, record_json FROM agent_artifacts
             WHERE lower(record_json) LIKE '%audio/%' OR lower(record_json) LIKE '%video/%'",
        )?;
        let iter = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        iter.collect::<Result<_, _>>()?
    };
    let mut update = c.prepare(
        "UPDATE agent_artifacts SET record_json = ?1 WHERE session = ?2 AND artifact = ?3",
    )?;
    for (session, artifact, record_json) in rows {
        if let Some(rewritten) = rewrite_json_bytes(record_json.as_bytes()) {
            let text = String::from_utf8(rewritten)
                .map_err(|e| StoreError::InvalidTransition(format!("v96 utf8: {e}")))?;
            update.execute(params![text, session, artifact])?;
        }
    }
    Ok(())
}

fn migrate_queue_items(c: &Connection) -> Result<(), StoreError> {
    let rows: Vec<(String, String, String)> = {
        let mut stmt = c.prepare(
            "SELECT session, request, entry_json FROM agent_queue_items
             WHERE lower(entry_json) LIKE '%audio/%' OR lower(entry_json) LIKE '%video/%'",
        )?;
        let iter = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        iter.collect::<Result<_, _>>()?
    };
    let mut update = c.prepare(
        "UPDATE agent_queue_items SET entry_json = ?1 WHERE session = ?2 AND request = ?3",
    )?;
    for (session, request, entry_json) in rows {
        if let Some(rewritten) = rewrite_json_bytes(entry_json.as_bytes()) {
            let text = String::from_utf8(rewritten)
                .map_err(|e| StoreError::InvalidTransition(format!("v96 utf8: {e}")))?;
            update.execute(params![text, session, request])?;
        }
    }
    Ok(())
}

fn migrate_content_column(
    c: &Connection,
    table: &str,
    column: &str,
    remapped: &mut HashMap<i64, i64>,
) -> Result<(), StoreError> {
    let select_sql = format!(
        "SELECT t.rowid, t.{column}, maka_content_bytes(b.payload, b.encoding)
         FROM {table} t
         JOIN contents b ON b.id = t.{column}"
    );
    let rows: Vec<(i64, i64, Vec<u8>)> = {
        let mut stmt = c.prepare(&select_sql)?;
        let iter = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        iter.collect::<Result<_, _>>()?
    };
    let update_sql = format!("UPDATE {table} SET {column} = ?1 WHERE rowid = ?2");
    let mut update = c.prepare(&update_sql)?;
    for (rowid, old_cid, raw) in rows {
        if let Some(&new_cid) = remapped.get(&old_cid) {
            if new_cid != old_cid {
                update.execute(params![new_cid, rowid])?;
            }
            continue;
        }
        let new_cid = if let Some(rewritten) = rewrite_json_bytes(&raw) {
            let digest = content_digest(&rewritten);
            content::put(c, &digest, &rewritten)?
        } else {
            old_cid
        };
        remapped.insert(old_cid, new_cid);
        if new_cid != old_cid {
            update.execute(params![new_cid, rowid])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rewrites_legacy_audio_and_video_kinds_without_touching_octet_stream() {
        let mut payload = json!({
            "artifact": {
                "kind": "file",
                "mimeType": "audio/wav",
                "name": "tool-audio.wav",
                "sizeBytes": 1024,
                "source": "tool_output"
            },
            "attachments": [
                {
                    "kind": "other",
                    "mimeType": "video/mp4",
                    "name": "clip.mp4",
                    "bytes": 2048,
                    "ref": { "kind": "session_file", "sessionId": "s1", "relativePath": "a1" }
                },
                {
                    "kind": "other",
                    "mimeType": "application/octet-stream",
                    "name": "not-really.mp3",
                    "bytes": 512,
                    "ref": { "kind": "session_file", "sessionId": "s1", "relativePath": "a2" }
                }
            ]
        });
        assert!(rewrite_media_kinds(&mut payload));
        assert_eq!(payload["artifact"]["kind"], "audio");
        assert_eq!(payload["attachments"][0]["kind"], "video");
        assert_eq!(payload["attachments"][1]["kind"], "other");
        // Idempotent second pass
        assert!(!rewrite_media_kinds(&mut payload));
    }
}
