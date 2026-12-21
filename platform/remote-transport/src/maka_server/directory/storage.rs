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

use super::{DbResult, Error, ONLINE_FOR_MS, Principal, TokenHash, authenticate};
use crate::maka_server::wire::*;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeMap, BTreeSet};

pub(in crate::maka_server) struct DirectoryHostInfo {
    pub display_name: String,
    pub online: bool,
    pub revoked: bool,
    pub mirror_paused: bool,
}

pub(in crate::maka_server) struct DirectoryStorageSnapshot {
    pub policy: StoragePolicy,
    pub hosts: BTreeMap<String, DirectoryHostInfo>,
    pub excluded_sessions: Vec<ExcludedSessionRow>,
    pub directory_db_bytes: u64,
}

pub(in crate::maka_server) struct ExcludedSessionRow {
    pub root_id: String,
    pub session_id: String,
    pub title: String,
    pub excluded_at_ms: u64,
}

pub(in crate::maka_server) fn require_admin(db: &Connection, token: TokenHash) -> DbResult<()> {
    match authenticate(db, token)? {
        Principal::Admin => Ok(()),
        Principal::Host(_) | Principal::Device(..) => Err(Error::Forbidden),
    }
}

pub(in crate::maka_server) fn validate_retention_days(retention_days: Option<u32>) -> DbResult<()> {
    if let Some(days) = retention_days
        && !(1..=MAX_RETENTION_DAYS).contains(&days)
    {
        return Err(Error::Invalid(
            "retention days must be between 1 and 3650 (or omitted to keep forever)",
        ));
    }
    Ok(())
}

pub(in crate::maka_server) fn get_global_policy(db: &Connection) -> DbResult<StoragePolicy> {
    let row = db
        .query_row(
            "SELECT retention_days, exclude_archived, updated_at_ms
             FROM mirror_storage_policy WHERE singleton = 1",
            [],
            |row| {
                Ok(StoragePolicy {
                    retention_days: row.get::<_, Option<u32>>(0)?,
                    exclude_archived: row.get::<_, i64>(1)? != 0,
                    updated_at_ms: Some(row.get::<_, u64>(2)?),
                })
            },
        )
        .optional()?;
    Ok(row.unwrap_or_default())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::maka_server) enum PendingMirrorOpKind {
    DeleteRoot,
    DeleteSession,
    PrunePolicy,
    RotateRootCursor,
}

impl PendingMirrorOpKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::DeleteRoot => "delete_root",
            Self::DeleteSession => "delete_session",
            Self::PrunePolicy => "prune_policy",
            Self::RotateRootCursor => "rotate_root_cursor",
        }
    }

    fn from_str(raw: &str) -> Option<Self> {
        match raw {
            "delete_root" => Some(Self::DeleteRoot),
            "delete_session" => Some(Self::DeleteSession),
            "prune_policy" => Some(Self::PrunePolicy),
            "rotate_root_cursor" => Some(Self::RotateRootCursor),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(in crate::maka_server) struct PendingMirrorOp {
    pub id: i64,
    pub kind: PendingMirrorOpKind,
    pub root_id: Option<String>,
    pub session_id: Option<String>,
}

pub(in crate::maka_server) fn enqueue_pending_op(
    db: &Connection,
    kind: PendingMirrorOpKind,
    root_id: Option<&str>,
    session_id: Option<&str>,
    now: u64,
) -> DbResult<i64> {
    db.execute(
        "INSERT INTO mirror_pending_ops (kind, root_id, session_id, created_at_ms)
         VALUES (?1, ?2, ?3, ?4)",
        params![kind.as_str(), root_id, session_id, now],
    )?;
    Ok(db.last_insert_rowid())
}

pub(in crate::maka_server) fn list_pending_ops(db: &Connection) -> DbResult<Vec<PendingMirrorOp>> {
    let mut stmt = db.prepare_cached(
        "SELECT id, kind, root_id, session_id FROM mirror_pending_ops ORDER BY id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut ops = Vec::with_capacity(rows.len());
    for (id, kind_raw, root_id, session_id) in rows {
        let Some(kind) = PendingMirrorOpKind::from_str(&kind_raw) else {
            return Err(Error::Internal(
                format!("unknown mirror_pending_ops kind: {kind_raw}").into(),
            ));
        };
        ops.push(PendingMirrorOp {
            id,
            kind,
            root_id,
            session_id,
        });
    }
    Ok(ops)
}

pub(in crate::maka_server) fn complete_pending_op(db: &Connection, id: i64) -> DbResult<()> {
    db.execute("DELETE FROM mirror_pending_ops WHERE id = ?1", [id])?;
    Ok(())
}

pub(in crate::maka_server) fn min_pending_op_id(db: &Connection) -> DbResult<Option<i64>> {
    Ok(
        db.query_row("SELECT MIN(id) FROM mirror_pending_ops", [], |row| {
            row.get(0)
        })?,
    )
}

/// Cancel unapplied DeleteRoot outbox entries for a root ONLY when the root is NOT paused.
/// Re-enrolling a still-paused Host rotates credentials without cancelling its pending purge.
pub(in crate::maka_server) fn cancel_pending_delete_root(
    db: &Connection,
    root_id: &str,
) -> DbResult<()> {
    db.execute(
        "DELETE FROM mirror_pending_ops
         WHERE kind = 'delete_root' AND root_id = ?1
           AND NOT EXISTS (
               SELECT 1 FROM mirror_host_policy
               WHERE root_id = ?1 AND mirror_paused = 1
           )",
        [root_id],
    )?;
    Ok(())
}

/// Cancel any unapplied DeleteSession outbox entries for a session when it is restored.
pub(in crate::maka_server) fn cancel_pending_delete_session(
    db: &Connection,
    root_id: &str,
    session_id: &str,
) -> DbResult<()> {
    db.execute(
        "DELETE FROM mirror_pending_ops
         WHERE kind = 'delete_session' AND root_id = ?1 AND session_id = ?2",
        params![root_id, session_id],
    )?;
    Ok(())
}

pub(in crate::maka_server) fn active_unpaused_root_ids(
    db: &Connection,
) -> DbResult<BTreeSet<String>> {
    let mut stmt = db.prepare_cached(
        "SELECT h.root_id
         FROM hosts h
         LEFT JOIN mirror_host_policy p ON p.root_id = h.root_id
         WHERE h.revoked_at_ms IS NULL AND COALESCE(p.mirror_paused, 0) = 0",
    )?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<BTreeSet<String>>>()?;
    Ok(rows)
}

pub(in crate::maka_server) fn resolve_effective_policy_patch(
    db: &Connection,
    preserve_retention: bool,
    retention_days: Option<u32>,
    exclude_archived: Option<bool>,
) -> DbResult<(Option<u32>, bool)> {
    let current = if preserve_retention || exclude_archived.is_none() {
        Some(get_global_policy(db)?)
    } else {
        None
    };
    let effective_days = if preserve_retention {
        current.as_ref().and_then(|p| p.retention_days)
    } else {
        retention_days
    };
    validate_retention_days(effective_days)?;
    let effective_exclude =
        exclude_archived.unwrap_or_else(|| current.as_ref().is_some_and(|p| p.exclude_archived));
    Ok((effective_days, effective_exclude))
}

pub(in crate::maka_server) fn set_global_policy(
    db: &Connection,
    token: TokenHash,
    preserve_retention: bool,
    retention_days: Option<u32>,
    exclude_archived: Option<bool>,
    now: u64,
) -> DbResult<StoragePolicy> {
    require_admin(db, token)?;
    let (effective_days, effective_exclude) =
        resolve_effective_policy_patch(db, preserve_retention, retention_days, exclude_archived)?;
    db.execute(
        "INSERT INTO mirror_storage_policy (singleton, retention_days, exclude_archived, updated_at_ms)
         VALUES (1, ?1, ?2, ?3)
         ON CONFLICT(singleton) DO UPDATE SET
             retention_days = excluded.retention_days,
             exclude_archived = excluded.exclude_archived,
             updated_at_ms = excluded.updated_at_ms",
        params![effective_days, i64::from(effective_exclude), now],
    )?;
    Ok(StoragePolicy {
        retention_days: effective_days,
        exclude_archived: effective_exclude,
        updated_at_ms: Some(now),
    })
}

pub(in crate::maka_server) fn effective_host_policy(
    db: &Connection,
    root_id: &str,
) -> DbResult<MirrorSyncPolicy> {
    let global = get_global_policy(db)?;
    let paused = db
        .query_row(
            "SELECT mirror_paused FROM mirror_host_policy WHERE root_id = ?1",
            [root_id],
            |row| Ok(row.get::<_, i64>(0)? != 0),
        )
        .optional()?
        .unwrap_or(false);
    let mut stmt = db.prepare_cached(
        "SELECT session_id FROM mirror_excluded_sessions WHERE root_id = ?1 ORDER BY session_id",
    )?;
    let excluded_session_ids = stmt
        .query_map([root_id], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(MirrorSyncPolicy {
        paused,
        retention_days: global.retention_days,
        exclude_archived: global.exclude_archived,
        excluded_session_ids,
    })
}

/// Hot-path policy fetch for apply_push: only queries exclusion rows for the
/// session IDs actually referenced in this push batch (O(batch) index seeks).
pub(in crate::maka_server) fn effective_push_policy(
    db: &Connection,
    root_id: &str,
    candidate_session_ids: &[String],
) -> DbResult<MirrorSyncPolicy> {
    let global = get_global_policy(db)?;
    let paused = db
        .query_row(
            "SELECT mirror_paused FROM mirror_host_policy WHERE root_id = ?1",
            [root_id],
            |row| Ok(row.get::<_, i64>(0)? != 0),
        )
        .optional()?
        .unwrap_or(false);
    let mut excluded_session_ids = Vec::new();
    if !candidate_session_ids.is_empty() {
        let mut stmt = db.prepare_cached(
            "SELECT 1 FROM mirror_excluded_sessions WHERE root_id = ?1 AND session_id = ?2",
        )?;
        for sid in candidate_session_ids {
            let excluded = stmt
                .query_row(params![root_id, sid], |_| Ok(()))
                .optional()?
                .is_some();
            if excluded && !excluded_session_ids.iter().any(|existing| existing == sid) {
                excluded_session_ids.push(sid.clone());
            }
        }
    }
    Ok(MirrorSyncPolicy {
        paused,
        retention_days: global.retention_days,
        exclude_archived: global.exclude_archived,
        excluded_session_ids,
    })
}

pub(in crate::maka_server) fn clear_orphan_policies_and_exclusions(
    db: &Connection,
) -> DbResult<()> {
    db.execute(
        "DELETE FROM mirror_host_policy
         WHERE root_id NOT IN (SELECT root_id FROM hosts WHERE revoked_at_ms IS NULL)",
        [],
    )?;
    db.execute(
        "DELETE FROM mirror_excluded_sessions
         WHERE root_id NOT IN (SELECT root_id FROM hosts WHERE revoked_at_ms IS NULL)",
        [],
    )?;
    Ok(())
}

pub(in crate::maka_server) fn backfill_excluded_title(
    db: &Connection,
    root_id: &str,
    session_id: &str,
    title: &str,
) -> DbResult<()> {
    db.execute(
        "UPDATE mirror_excluded_sessions
         SET title = ?3
         WHERE root_id = ?1 AND session_id = ?2 AND title = ''",
        params![root_id, session_id, title],
    )?;
    Ok(())
}

pub(in crate::maka_server) fn list_excluded_pairs(
    db: &Connection,
) -> DbResult<Vec<(String, String)>> {
    let mut stmt = db.prepare_cached("SELECT root_id, session_id FROM mirror_excluded_sessions")?;
    let rows = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub(in crate::maka_server) fn set_host_paused(
    db: &Connection,
    token: TokenHash,
    root_id: &str,
    paused: bool,
    now: u64,
) -> DbResult<()> {
    require_admin(db, token)?;
    let host_state: Option<Option<i64>> = db
        .query_row(
            "SELECT revoked_at_ms FROM hosts WHERE root_id = ?1",
            [root_id],
            |row| row.get(0),
        )
        .optional()?;
    match host_state {
        None => return Err(Error::NotFound),
        Some(Some(_)) => {
            return Err(Error::Conflict(
                "cannot pause or resume mirroring for a revoked computer; delete its mirror data instead",
            ));
        }
        Some(None) => {}
    }
    if paused {
        db.execute(
            "INSERT INTO mirror_host_policy (root_id, mirror_paused, updated_at_ms)
             VALUES (?1, 1, ?2)
             ON CONFLICT(root_id) DO UPDATE SET
                 mirror_paused = 1,
                 updated_at_ms = excluded.updated_at_ms",
            params![root_id, now],
        )?;
    } else {
        db.execute(
            "DELETE FROM mirror_host_policy WHERE root_id = ?1",
            [root_id],
        )?;
        cancel_pending_delete_root(db, root_id)?;
    }
    Ok(())
}

/// Checks whether a root belongs to an active (non-revoked) host whose mirroring
/// is currently NOT paused. Used to guard direct host mirror deletion so an online
/// unpaused host cannot silently re-upload deleted history seconds later.
pub(in crate::maka_server) fn verify_host_deletable(
    db: &Connection,
    token: TokenHash,
    root_id: &str,
) -> DbResult<bool> {
    require_admin(db, token)?;
    let active_host: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM hosts WHERE root_id = ?1 AND revoked_at_ms IS NULL)",
        [root_id],
        |row| row.get(0),
    )?;
    if !active_host {
        // Revoked or orphan root: permanently deletable and should also clear stale policy rows.
        clear_host_policy_and_exclusions(db, root_id)?;
        return Ok(true);
    }
    let paused = db
        .query_row(
            "SELECT mirror_paused FROM mirror_host_policy WHERE root_id = ?1",
            [root_id],
            |row| Ok(row.get::<_, i64>(0)? != 0),
        )
        .optional()?
        .unwrap_or(false);
    if !paused {
        return Err(Error::Conflict(
            "pause mirroring for this active computer before deleting its mirrored history",
        ));
    }
    Ok(false)
}

pub(in crate::maka_server) fn clear_host_policy_and_exclusions(
    db: &Connection,
    root_id: &str,
) -> DbResult<()> {
    db.execute(
        "DELETE FROM mirror_host_policy WHERE root_id = ?1",
        [root_id],
    )?;
    db.execute(
        "DELETE FROM mirror_excluded_sessions WHERE root_id = ?1",
        [root_id],
    )?;
    Ok(())
}

pub(in crate::maka_server) fn exclude_session(
    db: &Connection,
    token: TokenHash,
    root_id: &str,
    session_id: &str,
    title: &str,
    now: u64,
) -> DbResult<()> {
    require_admin(db, token)?;
    if session_id.trim().is_empty() {
        return Err(Error::Invalid("session id must not be empty"));
    }
    db.execute(
        "INSERT INTO mirror_excluded_sessions (root_id, session_id, title, excluded_at_ms)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(root_id, session_id) DO UPDATE SET
             title = CASE WHEN excluded.title != '' THEN excluded.title ELSE mirror_excluded_sessions.title END,
             excluded_at_ms = excluded.excluded_at_ms",
        params![root_id, session_id, title, now],
    )?;
    Ok(())
}

pub(in crate::maka_server) fn restore_session(
    db: &Connection,
    token: TokenHash,
    root_id: &str,
    session_id: &str,
) -> DbResult<bool> {
    require_admin(db, token)?;
    let removed = db.execute(
        "DELETE FROM mirror_excluded_sessions WHERE root_id = ?1 AND session_id = ?2",
        params![root_id, session_id],
    )?;
    cancel_pending_delete_session(db, root_id, session_id)?;
    Ok(removed != 0)
}

pub(in crate::maka_server) fn snapshot(
    db: &Connection,
    token: TokenHash,
    now: u64,
    directory_db_bytes: u64,
) -> DbResult<DirectoryStorageSnapshot> {
    require_admin(db, token)?;
    let policy = get_global_policy(db)?;
    let mut paused_map = BTreeMap::<String, bool>::new();
    {
        let mut stmt =
            db.prepare_cached("SELECT root_id, mirror_paused FROM mirror_host_policy")?;
        for row in stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? != 0))
        })? {
            let (root_id, paused) = row?;
            paused_map.insert(root_id, paused);
        }
    }
    let mut hosts = BTreeMap::new();
    {
        let mut stmt = db.prepare_cached(
            "SELECT root_id, display_name, last_heartbeat_at_ms, revoked_at_ms, liveness_online != 0 FROM hosts",
        )?;
        for row in stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<u64>>(2)?,
                row.get::<_, Option<u64>>(3)?,
                row.get::<_, bool>(4)?,
            ))
        })? {
            let (root_id, display_name, last_heartbeat, revoked_at, liveness_online) = row?;
            let revoked = revoked_at.is_some();
            let online = !revoked
                && liveness_online
                && last_heartbeat.is_some_and(|seen| now.saturating_sub(seen) < ONLINE_FOR_MS);
            let mirror_paused = paused_map.get(&root_id).copied().unwrap_or(false);
            hosts.insert(
                root_id,
                DirectoryHostInfo {
                    display_name,
                    online,
                    revoked,
                    mirror_paused,
                },
            );
        }
    }
    let mut excluded_sessions = Vec::new();
    {
        let mut stmt = db.prepare_cached(
            "SELECT root_id, session_id, title, excluded_at_ms
             FROM mirror_excluded_sessions
             ORDER BY excluded_at_ms DESC, root_id, session_id",
        )?;
        for row in stmt.query_map([], |row| {
            Ok(ExcludedSessionRow {
                root_id: row.get(0)?,
                session_id: row.get(1)?,
                title: row.get(2)?,
                excluded_at_ms: row.get(3)?,
            })
        })? {
            excluded_sessions.push(row?);
        }
    }
    Ok(DirectoryStorageSnapshot {
        policy,
        hosts,
        excluded_sessions,
        directory_db_bytes,
    })
}

pub(in crate::maka_server) fn active_root_ids(
    db: &Connection,
    token: TokenHash,
) -> DbResult<BTreeSet<String>> {
    require_admin(db, token)?;
    let mut stmt = db.prepare_cached("SELECT root_id FROM hosts WHERE revoked_at_ms IS NULL")?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<BTreeSet<String>>>()?;
    Ok(rows)
}
