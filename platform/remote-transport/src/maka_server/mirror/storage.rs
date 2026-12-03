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

use super::{advance_list_revision, session_kind};
use crate::maka_server::{
    directory::{DbResult, Error},
    wire::*,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::{collections::BTreeMap, path::Path};
use uuid::Uuid;

pub(in crate::maka_server) struct MirrorRootMetrics {
    pub root_id: String,
    pub mirror_enabled: bool,
    pub last_synced_at_ms: Option<u64>,
    pub session_count: u64,
    pub archived_session_count: u64,
    pub message_count: u64,
    pub content_bytes: u64,
}

pub(in crate::maka_server) struct MirrorLargeSession {
    pub root_id: String,
    pub session_id: String,
    pub title: String,
    pub kind: MirrorSessionKind,
    pub archived: bool,
    pub active: bool,
    pub message_count: u64,
    pub content_bytes: u64,
    pub updated_at_ms: u64,
}

pub(in crate::maka_server) struct MirrorStorageStats {
    pub mirror_db_bytes: u64,
    pub mirror_active_bytes: u64,
    pub mirror_reclaimable_bytes: u64,
    pub roots: BTreeMap<String, MirrorRootMetrics>,
    pub largest_sessions: Vec<MirrorLargeSession>,
}

pub(in crate::maka_server) fn db_file_size(path: &Path) -> u64 {
    let mut total = std::fs::metadata(path).map_or(0, |meta| meta.len());
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut aux = path.as_os_str().to_owned();
        aux.push(suffix);
        total = total.saturating_add(std::fs::metadata(aux).map_or(0, |meta| meta.len()));
    }
    total
}

pub(in crate::maka_server) fn page_metrics(db: &Connection) -> DbResult<(u64, u64)> {
    let page_size: u64 = db.pragma_query_value(None, "page_size", |row| row.get(0))?;
    let page_count: u64 = db.pragma_query_value(None, "page_count", |row| row.get(0))?;
    let freelist_count: u64 = db.pragma_query_value(None, "freelist_count", |row| row.get(0))?;
    let active_bytes = page_count
        .saturating_sub(freelist_count)
        .saturating_mul(page_size);
    let reclaimable_bytes = freelist_count.saturating_mul(page_size);
    Ok((active_bytes, reclaimable_bytes))
}

/// Rotates a root's synced_cursor so online Hosts observe an inventory mismatch
/// on their next mirror_sync and cleanly reconcile server-side deletions/restores.
pub(in crate::maka_server) fn rotate_root_cursor(db: &Connection, root_id: &str) -> DbResult<()> {
    db.execute(
        "UPDATE mirror_roots SET synced_cursor = ?2 WHERE root_id = ?1",
        params![root_id, Uuid::new_v4().to_string()],
    )?;
    Ok(())
}

/// Rotates synced_cursor for every existing mirror root (O(hosts)) so all live
/// Hosts reconcile when global retention or archive policy changes.
/// Atomically claim an outbox operation ID inside a mirror.sqlite transaction.
/// Returns true if this op_id has never been applied on mirror.sqlite; false if it was
/// already committed previously (making retries strictly exactly-once).
pub(in crate::maka_server) fn claim_pending_op(db: &Transaction<'_>, op_id: i64) -> DbResult<bool> {
    let inserted = db.execute(
        "INSERT OR IGNORE INTO mirror_applied_ops (op_id) VALUES (?1)",
        [op_id],
    )? != 0;
    Ok(inserted)
}

/// Garbage-collect applied op receipts strictly below the lowest still-pending op_id in
/// directory.sqlite (or all receipts when mirror_pending_ops is completely empty).
pub(in crate::maka_server) fn gc_applied_ops(
    db: &Connection,
    min_pending_op_id: Option<i64>,
) -> DbResult<()> {
    match min_pending_op_id {
        Some(min_id) => {
            db.execute("DELETE FROM mirror_applied_ops WHERE op_id < ?1", [min_id])?;
        }
        None => {
            db.execute("DELETE FROM mirror_applied_ops", [])?;
        }
    }
    Ok(())
}

/// Garbage-collect specific op receipts that were just deleted from mirror_pending_ops.
/// Safe to run after releasing the initial mirror permit because AUTOINCREMENT op_ids
/// are never reused and no newer concurrent op_id is affected.
pub(in crate::maka_server) fn gc_completed_ops(
    db: &Connection,
    completed_ids: &[i64],
) -> DbResult<()> {
    let mut stmt = db.prepare_cached("DELETE FROM mirror_applied_ops WHERE op_id = ?1")?;
    for id in completed_ids {
        stmt.execute([id])?;
    }
    Ok(())
}

pub(in crate::maka_server) fn list_mirror_root_ids(db: &Connection) -> DbResult<Vec<String>> {
    let mut stmt = db.prepare_cached("SELECT root_id FROM mirror_roots ORDER BY root_id")?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(rows)
}

pub(in crate::maka_server) fn rotate_all_cursors(db: &Connection) -> DbResult<()> {
    let roots: Vec<String> = {
        let mut stmt = db.prepare_cached("SELECT root_id FROM mirror_roots")?;
        stmt.query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for root in roots {
        rotate_root_cursor(db, &root)?;
    }
    Ok(())
}

/// Single-pass per-session aggregation: derives both per-root totals and
/// top-20 largest sessions from one scan of mirror_messages, counting logical
/// messages via COUNT(DISTINCT source_message_id).
pub(in crate::maka_server) fn inspect(
    db: &Connection,
    db_path: &Path,
) -> DbResult<MirrorStorageStats> {
    let mirror_db_bytes = db_file_size(db_path);
    let (mirror_active_bytes, mirror_reclaimable_bytes) = page_metrics(db)?;

    let mut roots = BTreeMap::new();
    {
        let mut stmt = db.prepare_cached(
            "SELECT root_id, mirror_enabled, last_synced_at_ms FROM mirror_roots",
        )?;
        for row in stmt.query_map([], |row| {
            Ok(MirrorRootMetrics {
                root_id: row.get(0)?,
                mirror_enabled: row.get::<_, i64>(1)? != 0,
                last_synced_at_ms: Some(row.get::<_, u64>(2)?),
                session_count: 0,
                archived_session_count: 0,
                message_count: 0,
                content_bytes: 0,
            })
        })? {
            let entry = row?;
            roots.insert(entry.root_id.clone(), entry);
        }
    }

    let mut sessions = Vec::new();
    {
        let mut stmt = db.prepare_cached(
            "SELECT s.root_id, s.session_id, s.title, s.kind, s.archived, s.activity, s.updated_at_ms,
                    COALESCE(m.message_count, 0) AS message_count,
                    LENGTH(CAST(s.title AS BLOB)) + COALESCE(m.body_bytes, 0) AS content_bytes
             FROM mirror_sessions s
             LEFT JOIN (
                 SELECT root_id, session_id,
                        COUNT(DISTINCT source_message_id) AS message_count,
                        SUM(LENGTH(CAST(body_text AS BLOB))) AS body_bytes
                 FROM mirror_messages
                 GROUP BY root_id, session_id
             ) m ON m.root_id = s.root_id AND m.session_id = s.session_id",
        )?;
        for row in stmt.query_map([], |row| {
            let kind_val: u8 = row.get(3)?;
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                kind_val,
                row.get::<_, i64>(4)? != 0,
                row.get::<_, u8>(5)? != 0,
                row.get::<_, u64>(6)?,
                row.get::<_, u64>(7)?,
                row.get::<_, u64>(8)?,
            ))
        })? {
            let (
                root_id,
                session_id,
                title,
                kind_val,
                archived,
                active,
                updated_at_ms,
                message_count,
                content_bytes,
            ) = row?;
            if let Some(entry) = roots.get_mut(&root_id) {
                entry.session_count = entry.session_count.saturating_add(1);
                if archived {
                    entry.archived_session_count = entry.archived_session_count.saturating_add(1);
                }
                entry.message_count = entry.message_count.saturating_add(message_count);
                entry.content_bytes = entry.content_bytes.saturating_add(content_bytes);
            }
            sessions.push(MirrorLargeSession {
                root_id,
                session_id,
                title,
                kind: session_kind(kind_val)?,
                archived,
                active,
                message_count,
                content_bytes,
                updated_at_ms,
            });
        }
    }

    sessions.sort_by(|a, b| {
        b.content_bytes
            .cmp(&a.content_bytes)
            .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
    });
    sessions.truncate(20);

    Ok(MirrorStorageStats {
        mirror_db_bytes,
        mirror_active_bytes,
        mirror_reclaimable_bytes,
        roots,
        largest_sessions: sessions,
    })
}

/// Filters candidate sessions FIRST, then aggregates mirror_messages strictly
/// via the (root_id, session_id) unique index so preview never scans the full DB.
pub(in crate::maka_server) fn preview_policy(
    db: &Connection,
    retention_days: Option<u32>,
    exclude_archived: bool,
    now_ms: u64,
) -> DbResult<StoragePolicyPreview> {
    let cutoff = retention_days
        .map(|days| now_ms.saturating_sub(u64::from(days).saturating_mul(MS_PER_DAY)));
    if cutoff.is_none() && !exclude_archived {
        return Ok(StoragePolicyPreview::default());
    }
    let cutoff_i64 = cutoff.map(|v| v as i64);
    let exclude_i64 = i64::from(exclude_archived);

    let (matching_sessions, matching_messages, estimated_content_bytes): (u64, u64, u64) = db
        .query_row(
            "SELECT COUNT(*),
                    COALESCE(SUM(
                        (SELECT COUNT(DISTINCT m.source_message_id)
                         FROM mirror_messages m
                         WHERE m.root_id = s.root_id AND m.session_id = s.session_id)
                    ), 0),
                    COALESCE(SUM(
                        LENGTH(CAST(s.title AS BLOB)) + COALESCE(
                            (SELECT SUM(LENGTH(CAST(m.body_text AS BLOB)))
                             FROM mirror_messages m
                             WHERE m.root_id = s.root_id AND m.session_id = s.session_id),
                            0
                        )
                    ), 0)
             FROM mirror_sessions s
             WHERE s.activity = 0
               AND (
                   (?1 IS NOT NULL AND s.updated_at_ms < ?1)
                   OR (?2 = 1 AND s.archived != 0)
               )",
            params![cutoff_i64, exclude_i64],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;

    let protected_active_sessions: u64 = db.query_row(
        "SELECT COUNT(*)
         FROM mirror_sessions s
         WHERE s.activity != 0
           AND (
               (?1 IS NOT NULL AND s.updated_at_ms < ?1)
               OR (?2 = 1 AND s.archived != 0)
           )",
        params![cutoff_i64, exclude_i64],
        |row| row.get(0),
    )?;

    Ok(StoragePolicyPreview {
        matching_sessions,
        matching_messages,
        estimated_content_bytes,
        protected_active_sessions,
    })
}

pub(in crate::maka_server) fn prune_by_policy(
    db: &Transaction<'_>,
    retention_days: Option<u32>,
    exclude_archived: bool,
    now_ms: u64,
) -> DbResult<(u64, u64)> {
    let cutoff = retention_days
        .map(|days| now_ms.saturating_sub(u64::from(days).saturating_mul(MS_PER_DAY)));
    if cutoff.is_none() && !exclude_archived {
        return Ok((0, 0));
    }
    let cutoff_i64 = cutoff.map(|v| v as i64);
    let exclude_i64 = i64::from(exclude_archived);

    let affected_roots: Vec<String> = {
        let mut stmt = db.prepare_cached(
            "SELECT DISTINCT root_id
             FROM mirror_sessions
             WHERE activity = 0
               AND (
                   (?1 IS NOT NULL AND updated_at_ms < ?1)
                   OR (?2 = 1 AND archived != 0)
               )",
        )?;
        stmt.query_map(params![cutoff_i64, exclude_i64], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    if affected_roots.is_empty() {
        return Ok((0, 0));
    }

    let removed_messages: u64 = db.query_row(
        "SELECT COALESCE(SUM(
             (SELECT COUNT(DISTINCT m.source_message_id)
              FROM mirror_messages m
              WHERE m.root_id = s.root_id AND m.session_id = s.session_id)
         ), 0)
         FROM mirror_sessions s
         WHERE s.activity = 0
           AND (
               (?1 IS NOT NULL AND s.updated_at_ms < ?1)
               OR (?2 = 1 AND s.archived != 0)
           )",
        params![cutoff_i64, exclude_i64],
        |row| row.get(0),
    )?;

    let removed_sessions = db.execute(
        "DELETE FROM mirror_sessions
         WHERE activity = 0
           AND (
               (?1 IS NOT NULL AND updated_at_ms < ?1)
               OR (?2 = 1 AND archived != 0)
           )",
        params![cutoff_i64, exclude_i64],
    )? as u64;

    for root in affected_roots {
        advance_list_revision(db, &root)?;
        rotate_root_cursor(db, &root)?;
    }

    Ok((removed_sessions, removed_messages))
}

pub(in crate::maka_server) fn purge_root(
    db: &Transaction<'_>,
    root_id: &str,
) -> DbResult<(u64, u64, u64)> {
    let sessions: u64 = db.query_row(
        "SELECT COUNT(*) FROM mirror_sessions WHERE root_id = ?1",
        [root_id],
        |row| row.get(0),
    )?;
    let messages: u64 = db.query_row(
        "SELECT COALESCE(SUM(
             (SELECT COUNT(DISTINCT m.source_message_id)
              FROM mirror_messages m
              WHERE m.root_id = s.root_id AND m.session_id = s.session_id)
         ), 0)
         FROM mirror_sessions s WHERE s.root_id = ?1",
        [root_id],
        |row| row.get(0),
    )?;
    let removed_roots =
        db.execute("DELETE FROM mirror_roots WHERE root_id = ?1", [root_id])? as u64;
    if removed_roots != 0 {
        db.execute(
            "UPDATE mirror_list_revision SET revision = lower(hex(randomblob(16))) WHERE singleton = 1",
            [],
        )?;
    }
    Ok((removed_roots, sessions, messages))
}

pub(in crate::maka_server) fn delete_session(
    db: &Transaction<'_>,
    root_id: &str,
    session_id: &str,
) -> DbResult<(u64, u64, Option<String>)> {
    let title: Option<String> = db
        .query_row(
            "SELECT title FROM mirror_sessions WHERE root_id = ?1 AND session_id = ?2",
            params![root_id, session_id],
            |row| row.get(0),
        )
        .optional()?;
    let messages: u64 = db.query_row(
        "SELECT COUNT(DISTINCT source_message_id) FROM mirror_messages WHERE root_id = ?1 AND session_id = ?2",
        params![root_id, session_id],
        |row| row.get(0),
    )?;
    let removed = db.execute(
        "DELETE FROM mirror_sessions WHERE root_id = ?1 AND session_id = ?2",
        params![root_id, session_id],
    )? as u64;
    if removed != 0 {
        advance_list_revision(db, root_id)?;
        rotate_root_cursor(db, root_id)?;
    }
    Ok((removed, messages, title))
}

pub(in crate::maka_server) fn compact(db: &mut Connection, db_path: &Path) -> DbResult<(u64, u64)> {
    let before = db_file_size(db_path);
    // Optimize FTS5 b-trees before VACUUM so tombstones and fragmented segments reclaim cleanly.
    db.execute(
        "INSERT INTO mirror_messages_fts(mirror_messages_fts) VALUES('optimize')",
        [],
    )
    .map_err(Error::from)?;
    db.execute_batch("VACUUM;").map_err(Error::from)?;
    let after = db_file_size(db_path);
    Ok((before, after))
}

/// Best-effort post-deletion compaction: logs errors without turning an already-committed
/// logical deletion into a 500 failure.
pub(in crate::maka_server) fn best_effort_compact(db: &mut Connection, db_path: &Path) -> u64 {
    match compact(db, db_path) {
        Ok((_, after)) => after,
        Err(error) => {
            tracing::warn!(%error, "mirror compaction failed after deletion committed");
            db_file_size(db_path)
        }
    }
}
