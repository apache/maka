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

use crate::Result;
use crate::maka_server::{
    directory::{self, DbResult, Error, MirrorHost, TokenHash, now_ms},
    wire::*,
};
use maka_event_log::root::FileLease;
use rusqlite::{Connection, ErrorCode, OptionalExtension, Row, Transaction, params};
use std::{collections::BTreeMap, path::Path};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};
use uuid::Uuid;

mod blocks;
pub(in crate::maka_server) mod storage;
mod transcript;

pub(in crate::maka_server) use transcript::get_session_transcript;

type Work = Box<dyn FnOnce(&mut Connection, &Path) + Send>;

#[derive(Clone)]
pub(in crate::maka_server) struct Store {
    jobs: mpsc::Sender<Work>,
}

impl Store {
    pub(in crate::maka_server) async fn open(
        state_dir: &Path,
    ) -> Result<(Self, JoinHandle<Result<()>>, oneshot::Sender<()>)> {
        let directory = state_dir.to_owned();
        let (jobs, mut work) = mpsc::channel::<Work>(1);
        let (ready, started) = oneshot::channel();
        let (directory_closed, closing) = oneshot::channel();
        let worker = tokio::task::spawn_blocking(move || {
            let _lease = FileLease::acquire(&directory.join("server.lock"))?;
            let db_path = directory.join("mirror.sqlite");
            let mut db = open_database(&db_path)?;
            if ready.send(()).is_ok() {
                while let Some(job) = work.blocking_recv() {
                    job(&mut db, &db_path);
                }
            }
            let closed = db.close().map_err(|(_, error)| error);
            // Hold the shared directory lease through both SQLite closes.
            let _ = closing.blocking_recv();
            closed.map_err(Into::into)
        });
        match started.await {
            Ok(()) => Ok((Self { jobs }, worker, directory_closed)),
            Err(error) => {
                drop(directory_closed);
                worker.await??;
                Err(error.into())
            }
        }
    }

    pub(in crate::maka_server) async fn transaction<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Transaction<'_>) -> DbResult<T> + Send + 'static,
    ) -> DbResult<T> {
        Self::submit(self.reserve().await?, work).await
    }

    /// Read-only / non-outbox cross-DB operation under global lock order
    /// (mirror permit -> directory tx -> mirror op). Preserves cancellation while waiting
    /// for admission so timed-out reads never pile up on the mirror worker.
    pub(in crate::maka_server) async fn with_directory_and_connection<D, T>(
        &self,
        directory: &directory::Store,
        dir_work: impl FnOnce(&Transaction<'_>, u64) -> DbResult<D> + Send + 'static,
        mirror_work: impl FnOnce(&mut Connection, &Path, D) -> DbResult<T> + Send + 'static,
    ) -> DbResult<T>
    where
        D: Send + 'static,
        T: Send + 'static,
    {
        let permit = self.reserve().await?;
        let dir_data = directory.transaction(dir_work).await?;
        let (reply, received) = oneshot::channel();
        permit.send(Box::new(move |db, path| {
            if reply.is_closed() {
                return;
            }
            let _ = reply.send(mirror_work(db, path, dir_data));
        }));
        received
            .await
            .map_err(|error| Error::Internal(error.into()))?
    }

    /// Crash-safe, exactly-once cross-DB mutation:
    /// 1. Awaits mirror permit in the caller's future (cancellable while queued).
    /// 2. Once admitted, detaches onto a spawned task so HTTP disconnect/timeout cannot
    ///    abandon the mirror step after directory commits.
    /// 3. Commits directory mutation + exact-target `mirror_pending_ops` row(s) atomically.
    /// 4. Executes `mirror_work`, which claims each op_id in `mirror_applied_ops` inside the
    ///    same mirror.sqlite transaction (strictly exactly-once on retry).
    /// 5. Clears completed op_ids from `mirror_pending_ops`.
    pub(in crate::maka_server) async fn with_directory_outbox_and_connection<D, T>(
        &self,
        directory: &directory::Store,
        dir_work: impl FnOnce(&Transaction<'_>, u64) -> DbResult<(D, Vec<i64>)> + Send + 'static,
        mirror_work: impl FnOnce(&mut Connection, &Path, D, &[i64]) -> DbResult<T> + Send + 'static,
    ) -> DbResult<T>
    where
        D: Send + 'static,
        T: Send + 'static,
    {
        let permit = self
            .jobs
            .clone()
            .reserve_owned()
            .await
            .map_err(|_| Error::Internal("mirror worker stopped".into()))?;
        let directory = directory.clone();
        let (reply, received) = oneshot::channel();
        tokio::spawn(async move {
            let result = async {
                let (dir_data, pending_op_ids, min_pending_id) = directory
                    .transaction(move |db, now| {
                        let (data, op_ids) = dir_work(db, now)?;
                        let min_pending = directory::storage::min_pending_op_id(db)?;
                        Ok((data, op_ids, min_pending))
                    })
                    .await?;
                let ids_for_mirror = pending_op_ids.clone();
                let (inner_tx, inner_rx) = oneshot::channel();
                permit.send(Box::new(move |db, path| {
                    let res = (|| {
                        storage::gc_applied_ops(db, min_pending_id)?;
                        mirror_work(db, path, dir_data, &ids_for_mirror)
                    })();
                    let _ = inner_tx.send(res);
                }));
                let mirror_res = inner_rx
                    .await
                    .map_err(|error| Error::Internal(error.into()))??;
                if !pending_op_ids.is_empty()
                    && let Err(error) = directory
                        .transaction(move |db, _| {
                            for op_id in pending_op_ids {
                                directory::storage::complete_pending_op(db, op_id)?;
                            }
                            Ok(())
                        })
                        .await
                {
                    tracing::warn!(
                        %error,
                        "failed to clear completed mirror pending ops; mirror_applied_ops prevents double execution"
                    );
                }
                Ok(mirror_res)
            }
            .await;
            let _ = reply.send(result);
        });
        received
            .await
            .map_err(|error| Error::Internal(error.into()))?
    }

    /// Snapshot existing mirror root IDs while cancellable, then execute an exact-target
    /// directory outbox transaction + mirror purge atomically (used by prune_orphans so replay
    /// never expands its target set to hosts revoked later).
    pub(in crate::maka_server) async fn with_mirror_roots_outbox<D, T>(
        &self,
        directory: &directory::Store,
        token: TokenHash,
        dir_work: impl FnOnce(&Transaction<'_>, u64, Vec<String>) -> DbResult<(D, Vec<i64>)>
        + Send
        + 'static,
        mirror_work: impl FnOnce(&mut Connection, &Path, D, &[i64]) -> DbResult<T> + Send + 'static,
    ) -> DbResult<T>
    where
        D: Send + 'static,
        T: Send + 'static,
    {
        // Authorize Admin BEFORE occupying the mirror worker to enumerate mirror_roots.
        directory
            .transaction(move |db, _| directory::storage::require_admin(db, token))
            .await?;
        let mirror_roots = {
            let permit = self.reserve().await?;
            let (tx, rx) = oneshot::channel();
            permit.send(Box::new(move |db, _| {
                if tx.is_closed() {
                    return;
                }
                let _ = tx.send(storage::list_mirror_root_ids(db));
            }));
            rx.await.map_err(|error| Error::Internal(error.into()))??
        };
        self.with_directory_outbox_and_connection(
            directory,
            move |db, now| dir_work(db, now, mirror_roots),
            mirror_work,
        )
        .await
    }

    /// Replays any persisted `mirror_pending_ops` rows left behind by a crash between a
    /// directory commit and its paired mirror commit. Strictly exactly-once via
    /// `mirror_applied_ops` and guarded against superseded active/restored directory state.
    pub(in crate::maka_server) async fn replay_pending_ops(
        &self,
        directory: &directory::Store,
    ) -> DbResult<usize> {
        use directory::storage::PendingMirrorOpKind;

        let permit = self
            .jobs
            .clone()
            .reserve_owned()
            .await
            .map_err(|_| Error::Internal("mirror worker stopped".into()))?;
        let directory = directory.clone();
        let (reply, received) = oneshot::channel();
        tokio::spawn(async move {
            let result = async {
                let (ops, policy, active_unpaused, excluded_pairs, now) = directory
                    .transaction(|db, now| {
                        let ops = directory::storage::list_pending_ops(db)?;
                        if ops.is_empty() {
                            return Ok((
                                ops,
                                StoragePolicy::default(),
                                std::collections::BTreeSet::new(),
                                std::collections::BTreeSet::new(),
                                now,
                            ));
                        }
                        let policy = directory::storage::get_global_policy(db)?;
                        let active_unpaused = directory::storage::active_unpaused_root_ids(db)?;
                        let excluded_pairs: std::collections::BTreeSet<(String, String)> =
                            directory::storage::list_excluded_pairs(db)?
                                .into_iter()
                                .collect();
                        Ok((ops, policy, active_unpaused, excluded_pairs, now))
                    })
                    .await?;
                if ops.is_empty() {
                    let (gc_tx, gc_rx) = oneshot::channel();
                    permit.send(Box::new(move |db, _path| {
                        let _ = gc_tx.send(storage::gc_applied_ops(db, None));
                    }));
                    gc_rx
                        .await
                        .map_err(|error| Error::Internal(error.into()))??;
                    return Ok(0usize);
                }
                let min_pending_id = ops.first().map(|op| op.id);
                let completed_ids: Vec<i64> = ops.iter().map(|op| op.id).collect();
                let count = completed_ids.len();
                let (inner_tx, inner_rx) = oneshot::channel();
                permit.send(Box::new(move |db, _path| {
                    let res = (|| -> DbResult<()> {
                        let tx = db.transaction()?;
                        storage::gc_applied_ops(&tx, min_pending_id)?;
                        for op in &ops {
                            if !storage::claim_pending_op(&tx, op.id)? {
                                // Already committed on mirror.sqlite; only outbox cleanup had failed.
                                continue;
                            }
                            match op.kind {
                                PendingMirrorOpKind::DeleteRoot => {
                                    if let Some(root_id) = op.root_id.as_deref()
                                        && !active_unpaused.contains(root_id)
                                    {
                                        let _ = storage::purge_root(&tx, root_id)?;
                                    }
                                }
                                PendingMirrorOpKind::DeleteSession => {
                                    if let (Some(root_id), Some(session_id)) =
                                        (op.root_id.as_deref(), op.session_id.as_deref())
                                        && excluded_pairs
                                            .contains(&(root_id.to_owned(), session_id.to_owned()))
                                    {
                                        let _ = storage::delete_session(&tx, root_id, session_id)?;
                                    }
                                }
                                PendingMirrorOpKind::PrunePolicy => {
                                    let _ = storage::prune_by_policy(
                                        &tx,
                                        policy.retention_days,
                                        policy.exclude_archived,
                                        now,
                                    )?;
                                    storage::rotate_all_cursors(&tx)?;
                                }
                                PendingMirrorOpKind::RotateRootCursor => {
                                    if let Some(root_id) = op.root_id.as_deref() {
                                        storage::rotate_root_cursor(&tx, root_id)?;
                                    }
                                }
                            }
                        }
                        tx.commit()?;
                        Ok(())
                    })();
                    let _ = inner_tx.send(res);
                }));
                inner_rx
                    .await
                    .map_err(|error| Error::Internal(error.into()))??;
                directory
                    .transaction(move |db, _| {
                        for id in completed_ids {
                            directory::storage::complete_pending_op(db, id)?;
                        }
                        Ok(())
                    })
                    .await?;
                Ok(count)
            }
            .await;
            let _ = reply.send(result);
        });
        received
            .await
            .map_err(|error| Error::Internal(error.into()))?
    }

    pub(in crate::maka_server) async fn host_transaction_with_policy<T: Send + 'static>(
        &self,
        directory: &directory::Store,
        token: TokenHash,
        work: impl FnOnce(&Transaction<'_>, &RegisteredRootId, MirrorSyncPolicy) -> DbResult<T>
        + Send
        + 'static,
    ) -> DbResult<T> {
        // The one-slot queue keeps revocation's barrier behind any job authorized here.
        let permit = self.reserve().await?;
        let (root, policy) = directory
            .transaction(move |db, _| {
                let root = directory::host_root(db, token)?;
                let policy = directory::storage::effective_host_policy(db, root.as_str())?;
                Ok((root, policy))
            })
            .await?;
        Self::submit(permit, move |db| work(db, &root, policy)).await
    }

    /// Hot-path variant for apply_push: only checks exclusions for the candidate session IDs
    /// actually present in this push delta.
    pub(in crate::maka_server) async fn host_push_transaction<T: Send + 'static>(
        &self,
        directory: &directory::Store,
        token: TokenHash,
        candidate_session_ids: Vec<String>,
        work: impl FnOnce(&Transaction<'_>, &RegisteredRootId, MirrorSyncPolicy) -> DbResult<T>
        + Send
        + 'static,
    ) -> DbResult<T> {
        let permit = self.reserve().await?;
        let (root, policy) = directory
            .transaction(move |db, _| {
                let root = directory::host_root(db, token)?;
                let policy = directory::storage::effective_push_policy(
                    db,
                    root.as_str(),
                    &candidate_session_ids,
                )?;
                Ok((root, policy))
            })
            .await?;
        Self::submit(permit, move |db| work(db, &root, policy)).await
    }

    async fn reserve(&self) -> DbResult<mpsc::Permit<'_, Work>> {
        self.jobs
            .reserve()
            .await
            .map_err(|_| Error::Internal("mirror worker stopped".into()))
    }

    async fn submit<T: Send + 'static>(
        permit: mpsc::Permit<'_, Work>,
        work: impl FnOnce(&Transaction<'_>) -> DbResult<T> + Send + 'static,
    ) -> DbResult<T> {
        let (reply, received) = oneshot::channel();
        permit.send(Box::new(move |db, _| {
            if reply.is_closed() {
                return;
            }
            let result = (|| {
                let tx = db.transaction()?;
                let output = work(&tx)?;
                tx.commit()?;
                Ok(output)
            })();
            let _ = reply.send(result);
        }));
        received
            .await
            .map_err(|error| Error::Internal(error.into()))?
    }
}

fn open_database(path: &Path) -> Result<Connection> {
    const VERSION: u32 = 3;
    let open = || -> rusqlite::Result<Option<(Connection, u32)>> {
        let db = Connection::open(path)?;
        let version = db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))?;
        if version == VERSION || version == 2 {
            db.prepare("SELECT rowid FROM mirror_messages_fts LIMIT 0")?;
            Ok(Some((db, version)))
        } else if version == 1 {
            db.prepare("SELECT id FROM mirror_messages LIMIT 0")?;
            Ok(Some((db, version)))
        } else {
            Ok(None)
        }
    };
    let (mut db, mut version) = match open() {
        Ok(Some(pair)) => pair,
        Ok(None) => {
            remove_database(path)?;
            (Connection::open(path)?, 0)
        }
        Err(error)
            if matches!(
                error.sqlite_error_code(),
                Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
            ) =>
        {
            tracing::warn!(%error, "rebuilding corrupt Maka Server mirror");
            remove_database(path)?;
            (Connection::open(path)?, 0)
        }
        Err(error) => return Err(error.into()),
    };
    // A committed purge must also remove the journal pages that held the old text.
    db.pragma_update(None, "journal_mode", "DELETE")?;
    db.pragma_update(None, "foreign_keys", true)?;
    db.pragma_update(None, "secure_delete", true)?;
    db.pragma_update(None, "temp_store", "FILE")?;
    db.pragma_update(None, "cache_size", -16384)?;
    let mut migrated_from_v1 = false;
    if version == 1 {
        migrate_v1_to_v2(&mut db)?;
        version = 2;
        migrated_from_v1 = true;
    }
    if version == 2 {
        migrate_v2_to_v3(&mut db)?;
        version = VERSION;
    }
    if version != VERSION {
        db.pragma_update(None, "page_size", 16384)?;
        db.pragma_update(None, "auto_vacuum", "FULL")?;
        let tx = db.transaction()?;
        tx.execute_batch(include_str!("mirror/schema.sql"))?;
        tx.commit()?;
    }
    // Idempotent tables for strictly-once outbox replay and legacy Host policy-drop tracking
    // without wiping existing mirror databases.
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS mirror_applied_ops (
            op_id INTEGER PRIMARY KEY
        ) STRICT;
        CREATE TABLE IF NOT EXISTS mirror_dropped_sessions (
            root_id TEXT NOT NULL REFERENCES mirror_roots(root_id) ON DELETE CASCADE,
            session_id TEXT NOT NULL,
            PRIMARY KEY (root_id, session_id)
        ) WITHOUT ROWID, STRICT;",
    )?;
    reclaim_excess_freelist(&mut db, path, migrated_from_v1);
    Ok(db)
}

/// Minimum un-reclaimed freelist size before open_database compacts mirror.sqlite on startup.
const MIRROR_VACUUM_MIN_FREELIST_BYTES: u64 = 32 * 1024 * 1024;
/// Small legacy mirror DBs with auto_vacuum != FULL upgrade immediately while rewrite is cheap.
const MIRROR_AUTO_UPGRADE_SMALL_DB_BYTES: u64 = 64 * 1024 * 1024;
const MIRROR_VACUUM_DISK_HEADROOM_BYTES: u64 = 64 * 1024 * 1024;
const MIRROR_TARGET_PAGE_SIZE: u64 = 16384;

fn mirror_has_enough_vacuum_disk_space(db_path: &Path, live_bytes: u64) -> bool {
    let Some(db_dir) = db_path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return false;
    };
    maka_event_log::root_store::has_enough_vacuum_disk_space(
        db_dir,
        live_bytes,
        MIRROR_VACUUM_DISK_HEADROOM_BYTES,
    )
}

fn reclaim_excess_freelist(db: &mut Connection, path: &Path, migrated_from_v1: bool) {
    let stats = (|| -> rusqlite::Result<(u64, u64, u64, i64)> {
        let page_size: i64 = db.pragma_query_value(None, "page_size", |r| r.get(0))?;
        let page_count: i64 = db.pragma_query_value(None, "page_count", |r| r.get(0))?;
        let freelist_count: i64 = db.pragma_query_value(None, "freelist_count", |r| r.get(0))?;
        let auto_vacuum: i64 = db.pragma_query_value(None, "auto_vacuum", |r| r.get(0))?;
        Ok((
            page_size.max(0) as u64,
            page_count.max(0) as u64,
            freelist_count.max(0) as u64,
            auto_vacuum,
        ))
    })();
    let Ok((page_size, page_count, freelist_count, auto_vacuum)) = stats else {
        return;
    };
    if !migrated_from_v1 && auto_vacuum == 1 && page_size == MIRROR_TARGET_PAGE_SIZE {
        return;
    }

    // INCREMENTAL (2) and FULL (1) share the same on-disk pointer-map layout, so an existing
    // 16 KiB INCREMENTAL mirror can drain any freelist and switch to FULL without a full VACUUM.
    if !migrated_from_v1 && auto_vacuum == 2 && page_size == MIRROR_TARGET_PAGE_SIZE {
        let switched = (|| -> rusqlite::Result<()> {
            if freelist_count > 0 {
                let mut stmt = db.prepare("PRAGMA incremental_vacuum")?;
                let mut rows = stmt.query([])?;
                while rows.next()?.is_some() {}
            }
            db.pragma_update(None, "auto_vacuum", "FULL")?;
            Ok(())
        })();
        if let Err(error) = switched {
            tracing::warn!(%error, "mirror INCREMENTAL->FULL switch failed on open");
        }
        return;
    }

    let freelist_bytes = freelist_count.saturating_mul(page_size);
    let live_bytes = page_count
        .saturating_sub(freelist_count)
        .saturating_mul(page_size);
    let has_excess_freelist = freelist_bytes >= MIRROR_VACUUM_MIN_FREELIST_BYTES
        && page_count > 0
        && freelist_count.saturating_mul(4) >= page_count;
    let small_legacy_upgrade = auto_vacuum != 1 && live_bytes <= MIRROR_AUTO_UPGRADE_SMALL_DB_BYTES;
    if !migrated_from_v1 && !has_excess_freelist && !small_legacy_upgrade {
        return;
    }

    if !mirror_has_enough_vacuum_disk_space(path, live_bytes) {
        tracing::warn!(
            freelist_bytes,
            live_bytes,
            "skipping mirror startup VACUUM due to insufficient free disk space"
        );
        return;
    }

    let before = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let vacuum_result = (|| -> rusqlite::Result<()> {
        let _ = db.execute(
            "INSERT INTO mirror_messages_fts(mirror_messages_fts) VALUES('optimize')",
            [],
        );
        db.pragma_update(None, "auto_vacuum", "FULL")?;
        db.pragma_update(None, "page_size", MIRROR_TARGET_PAGE_SIZE as i64)?;
        db.execute_batch("VACUUM;")?;
        Ok(())
    })();
    match vacuum_result {
        Ok(()) => {
            let after = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            tracing::info!(
                bytes_before = before,
                bytes_after = after,
                migrated_from_v1,
                "reclaimed mirror.sqlite freelist on open"
            );
        }
        Err(error) => {
            tracing::warn!(%error, "mirror startup VACUUM failed; continuing with existing file");
        }
    }
}

fn migrate_v1_to_v2(db: &mut Connection) -> Result<()> {
    let tx = db.transaction()?;
    tx.execute_batch(
        "DROP TRIGGER IF EXISTS mirror_title_insert;
         DROP TRIGGER IF EXISTS mirror_title_update;
         DROP TRIGGER IF EXISTS mirror_title_delete;
         DROP TRIGGER IF EXISTS mirror_body_insert;
         DROP TRIGGER IF EXISTS mirror_body_update;
         DROP TRIGGER IF EXISTS mirror_body_delete;
         DROP TABLE IF EXISTS mirror_messages_fts;
         ALTER TABLE mirror_sessions ADD COLUMN message_count INTEGER NOT NULL DEFAULT 0 CHECK (message_count >= 0);
         ALTER TABLE mirror_sessions ADD COLUMN body_bytes INTEGER NOT NULL DEFAULT 0 CHECK (body_bytes >= 0);
         CREATE TABLE mirror_message_blocks (
             id INTEGER PRIMARY KEY,
             session_row_id INTEGER NOT NULL REFERENCES mirror_sessions(id) ON DELETE CASCADE,
             first_seq INTEGER NOT NULL CHECK (first_seq >= 0),
             last_seq INTEGER NOT NULL CHECK (last_seq >= first_seq),
             part_count INTEGER NOT NULL CHECK (part_count > 0),
             body_bytes INTEGER NOT NULL CHECK (body_bytes >= 0),
             first_source_id TEXT NOT NULL,
             last_source_id TEXT NOT NULL,
             distinct_sources INTEGER NOT NULL CHECK (distinct_sources >= 0),
             encoding INTEGER NOT NULL CHECK (encoding IN (0, 1, 2, 3)),
             logical_bytes INTEGER,
             payload BLOB NOT NULL,
             UNIQUE (session_row_id, first_seq)
         ) STRICT;
         CREATE INDEX mirror_message_blocks_session_last
             ON mirror_message_blocks(session_row_id, last_seq);
         CREATE VIRTUAL TABLE mirror_messages_fts USING fts5(
             title, body_text, content='', contentless_delete=1, detail=none, tokenize='unicode61'
         );
         INSERT INTO mirror_messages_fts(mirror_messages_fts, rank) VALUES('secure-delete', 1);
         CREATE TRIGGER mirror_title_insert AFTER INSERT ON mirror_sessions BEGIN
             INSERT INTO mirror_messages_fts(rowid, title, body_text)
             VALUES(-new.id, new.title, '');
         END;
         CREATE TRIGGER mirror_title_update AFTER UPDATE OF title ON mirror_sessions WHEN old.title<>new.title BEGIN
             DELETE FROM mirror_messages_fts WHERE rowid=-old.id;
             INSERT INTO mirror_messages_fts(rowid, title, body_text)
             VALUES(-new.id, new.title, '');
         END;
         CREATE TRIGGER mirror_title_delete AFTER DELETE ON mirror_sessions BEGIN
             DELETE FROM mirror_messages_fts WHERE rowid=-old.id;
         END;
         INSERT INTO mirror_messages_fts(rowid, title, body_text)
         SELECT -id, title, '' FROM mirror_sessions;",
    )?;
    blocks::migrate_v1_messages_in_tx(&tx).map_err(|e| Error::Internal(e.to_string().into()))?;
    tx.execute_batch(
        "DROP TABLE mirror_messages;
         PRAGMA user_version = 2;",
    )?;
    tx.commit()?;
    Ok(())
}

fn migrate_v2_to_v3(db: &mut Connection) -> Result<()> {
    let tx = db.transaction()?;
    tx.execute_batch(
        "ALTER TABLE mirror_sessions ADD COLUMN history_source_digest TEXT;
         PRAGMA user_version = 3;",
    )?;
    tx.commit()?;
    Ok(())
}

fn remove_database(path: &Path) -> std::io::Result<()> {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        match std::fs::remove_file(file) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn root_status(db: &Connection, root: &str) -> DbResult<(Option<Uuid>, bool)> {
    let row = db
        .query_row(
            "SELECT synced_cursor, mirror_enabled FROM mirror_roots WHERE root_id=?1",
            [root],
            |row| Ok((row.get::<_, String>(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((cursor, enabled)) = row else {
        return Ok((None, true));
    };
    let cursor = cursor
        .parse()
        .map_err(|error: uuid::Error| Error::Internal(error.into()))?;
    Ok((Some(cursor), enabled))
}

pub(in crate::maka_server) fn sync(
    db: &Connection,
    root: &RegisteredRootId,
    cursor: Option<Uuid>,
    policy: MirrorSyncPolicy,
) -> DbResult<MirrorSync> {
    let root = root.as_str();
    let (current, mirror_enabled) = root_status(db, root)?;
    let inventory = if current != cursor {
        let ids = |sql| -> rusqlite::Result<Vec<String>> {
            db.prepare_cached(sql)?
                .query_map([root], |row| row.get(0))?
                .collect()
        };
        let history_digests = db
            .prepare_cached(
                "SELECT session_id, history_source_digest FROM mirror_sessions
                 WHERE root_id=?1 AND history_source_digest IS NOT NULL",
            )?
            .query_map([root], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<BTreeMap<String, String>>>()?;
        Some(MirrorInventory {
            project_ids: ids("SELECT project_id FROM mirror_projects WHERE root_id=?1")?,
            session_ids: ids("SELECT session_id FROM mirror_sessions WHERE root_id=?1")?,
            history_digests,
        })
    } else {
        None
    };
    Ok(MirrorSync {
        cursor: current,
        mirror_enabled,
        inventory,
        policy: Some(policy),
        supports_history_digests: true,
    })
}

pub(in crate::maka_server) fn apply_push(
    db: &Transaction<'_>,
    root: &RegisteredRootId,
    push: MirrorPush,
    policy: &MirrorSyncPolicy,
) -> DbResult<MirrorPushed> {
    let root = root.as_str();
    let now = now_ms().map_err(Error::Internal)?;
    let (current, enabled) = root_status(db, root)?;
    let (previous_cursor, cursor, delta) = match push {
        MirrorPush::Update {
            previous_cursor,
            cursor,
            delta,
        } => (previous_cursor, cursor, delta),
        MirrorPush::Disable { previous_cursor } => {
            if !enabled {
                return Ok(MirrorPushed::Disabled);
            }
            if previous_cursor != current {
                return Ok(MirrorPushed::CursorMismatch { cursor: current });
            }
            blocks::delete_root_fts(db, root)?;
            let removed = db.execute("DELETE FROM mirror_roots WHERE root_id=?1", [root])?;
            db.execute(
                "INSERT INTO mirror_roots (root_id,synced_cursor,last_synced_at_ms,mirror_enabled,list_revision)
                 VALUES (?1,?2,?3,0,lower(hex(randomblob(16))))",
                params![root, Uuid::new_v4().to_string(), now],
            )?;
            if removed != 0 {
                advance_list_revision(db, root)?;
            }
            return Ok(MirrorPushed::Disabled);
        }
    };
    if Some(cursor) == current && previous_cursor != current {
        return Ok(MirrorPushed::Applied { cursor });
    }
    if previous_cursor != current {
        return Ok(MirrorPushed::CursorMismatch { cursor: current });
    }
    if Some(cursor) == current {
        return Err(Error::Invalid("the mirror cursor must advance"));
    }
    db.execute(
        "INSERT INTO mirror_roots (root_id,synced_cursor,last_synced_at_ms,mirror_enabled,list_revision)
         VALUES (?1,?2,?3,1,lower(hex(randomblob(16))))
         ON CONFLICT(root_id) DO UPDATE SET synced_cursor=excluded.synced_cursor,
             last_synced_at_ms=excluded.last_synced_at_ms, mirror_enabled=1",
        params![root, cursor.to_string(), now],
    )?;
    if policy.paused {
        // While paused, drop additive writes so no new data enters the mirror, but still
        // execute Host privacy retractions (mirror:off, incognito, local deletion) and advance
        // synced_cursor so older Hosts that ignore MirrorSync.policy do not retry-loop.
        apply_removals_only(
            db,
            root,
            delta.removed_session_ids,
            delta.removed_project_ids,
        )?;
        return Ok(MirrorPushed::Applied { cursor });
    }
    let needs_reconcile = apply_delta(db, root, *delta, policy, now)?;
    if needs_reconcile {
        // Rotate synced_cursor when:
        // (a) an existing mirrored session was deleted under server policy, OR
        // (b) a previously policy-dropped session was re-admitted without history in this delta
        //     (e.g. a legacy Host unarchived a dropped session while holding a stale HistoryState).
        // On the next mirror_sync the Host resets KnownSession = None and uploads full history.
        storage::rotate_root_cursor(db, root)?;
    }
    Ok(MirrorPushed::Applied { cursor })
}

fn advance_list_revision(db: &Connection, root: &str) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE mirror_roots SET list_revision=lower(hex(randomblob(16))) WHERE root_id=?1",
        [root],
    )?;
    db.execute(
        "UPDATE mirror_list_revision SET revision=lower(hex(randomblob(16))) WHERE singleton=1",
        [],
    )?;
    Ok(())
}

fn session_row_id(db: &Connection, root: &str, session: &str) -> DbResult<Option<i64>> {
    Ok(db
        .prepare_cached("SELECT id FROM mirror_sessions WHERE root_id=?1 AND session_id=?2")?
        .query_row(params![root, session], |row| row.get::<_, i64>(0))
        .optional()?)
}

fn session_exists(db: &Connection, root: &str, session: &str) -> DbResult<bool> {
    Ok(session_row_id(db, root, session)?.is_some())
}

fn apply_removals(
    db: &Connection,
    root: &str,
    removed_session_ids: Vec<String>,
    removed_project_ids: Vec<String>,
) -> DbResult<bool> {
    let mut list_changed = false;
    for session in removed_session_ids {
        blocks::delete_session_fts(db, root, &session)?;
        list_changed |= db
            .prepare_cached("DELETE FROM mirror_sessions WHERE root_id=?1 AND session_id=?2")?
            .execute(params![root, session])?
            != 0;
        db.prepare_cached(
            "DELETE FROM mirror_dropped_sessions WHERE root_id=?1 AND session_id=?2",
        )?
        .execute(params![root, session])?;
    }
    for project in removed_project_ids {
        list_changed |= db
            .prepare_cached(
                "UPDATE mirror_sessions SET project_id=NULL WHERE root_id=?1 AND project_id=?2",
            )?
            .execute(params![root, project])?
            != 0;
        list_changed |= db
            .prepare_cached("DELETE FROM mirror_projects WHERE root_id=?1 AND project_id=?2")?
            .execute(params![root, project])?
            != 0;
    }
    Ok(list_changed)
}

fn apply_removals_only(
    db: &Connection,
    root: &str,
    removed_session_ids: Vec<String>,
    removed_project_ids: Vec<String>,
) -> DbResult<()> {
    if apply_removals(db, root, removed_session_ids, removed_project_ids)? {
        advance_list_revision(db, root)?;
    }
    Ok(())
}

fn apply_delta(
    db: &Connection,
    root: &str,
    delta: MirrorDelta,
    policy: &MirrorSyncPolicy,
    now: u64,
) -> DbResult<bool> {
    let mut list_changed = apply_removals(
        db,
        root,
        delta.removed_session_ids,
        delta.removed_project_ids,
    )?;
    let mut needs_reconcile = false;
    let has_filters = policy.has_filters();
    let history_session_id = delta.history.as_ref().map(|h| h.session_id.clone());
    for project in delta.projects {
        list_changed |=
            db.prepare_cached(
                "INSERT INTO mirror_projects VALUES (?1,?2,?3,?4,?5,?6)
             ON CONFLICT(root_id,project_id) DO UPDATE SET name=excluded.name,path=excluded.path,
                 repo_identity=excluded.repo_identity,updated_at_ms=excluded.updated_at_ms
             WHERE repo_identity IS NOT excluded.repo_identity OR name!=excluded.name
                OR path IS NOT excluded.path OR updated_at_ms!=excluded.updated_at_ms",
            )?
            .execute(params![
                root,
                project.project_id,
                project.name,
                project.path,
                project.repo_identity,
                project.updated_at_ms
            ])? != 0;
    }
    for session in delta.sessions {
        let active = session.activity != MirrorActivity::Idle;
        if !policy.permits_session(
            &session.session_id,
            session.archived,
            active,
            session.updated_at_ms,
            now,
        ) {
            blocks::delete_session_fts(db, root, &session.session_id)?;
            let deleted = db
                .prepare_cached("DELETE FROM mirror_sessions WHERE root_id=?1 AND session_id=?2")?
                .execute(params![root, session.session_id])?
                != 0;
            db.prepare_cached(
                "INSERT OR IGNORE INTO mirror_dropped_sessions (root_id, session_id) VALUES (?1, ?2)",
            )?
            .execute(params![root, session.session_id])?;
            list_changed |= deleted;
            needs_reconcile |= deleted;
            continue;
        }
        let was_dropped = db
            .prepare_cached(
                "DELETE FROM mirror_dropped_sessions WHERE root_id=?1 AND session_id=?2",
            )?
            .execute(params![root, session.session_id])?
            != 0;
        if was_dropped && history_session_id.as_deref() != Some(session.session_id.as_str()) {
            // This session was previously filtered/dropped by server policy (e.g. archived on a
            // legacy Host) and is now being re-admitted without history in this delta. Rotate
            // synced_cursor once so the legacy Host clears its cached HistoryState and re-uploads
            // the full transcript, without affecting normal 2-step uploads of brand-new sessions.
            needs_reconcile = true;
        }
        list_changed |= db.prepare_cached(
            "INSERT INTO mirror_sessions (root_id,session_id,project_id,title,kind,activity,archived,pending_approvals_count,updated_at_ms)
             VALUES (?1,?2,?3,?4,?5,?6,?7,0,?8)
             ON CONFLICT(root_id,session_id) DO UPDATE SET project_id=excluded.project_id,title=excluded.title,
                 kind=excluded.kind,activity=excluded.activity,archived=excluded.archived,
                 updated_at_ms=excluded.updated_at_ms
             WHERE project_id IS NOT excluded.project_id OR title!=excluded.title OR kind!=excluded.kind
                OR activity!=excluded.activity OR archived!=excluded.archived OR updated_at_ms!=excluded.updated_at_ms",
        )?.execute(params![root, session.session_id, session.project_id, session.title,
            session.kind as u8, session.activity as u8, session.archived, session.updated_at_ms])? != 0;
    }
    if let Some(history) = delta.history {
        match session_row_id(db, root, &history.session_id)? {
            None => {
                if !has_filters {
                    return Err(Error::Invalid("mirror session does not exist"));
                }
            }
            Some(sid) => {
                let history_changed = blocks::upsert_history_parts(
                    db,
                    sid,
                    history.messages,
                    history.truncate_after,
                )?;
                let next_digest = if history.truncate_after.is_some() {
                    history.source_digest.as_deref()
                } else {
                    None
                };
                if history_changed {
                    db.prepare_cached(
                        "UPDATE mirror_sessions
                         SET history_revision=lower(hex(randomblob(16))),
                             history_source_digest=?2
                         WHERE id=?1",
                    )?
                    .execute(params![sid, next_digest])?;
                } else if let Some(digest) = next_digest {
                    db.prepare_cached(
                        "UPDATE mirror_sessions
                         SET history_source_digest=?2
                         WHERE id=?1 AND history_source_digest IS NOT ?2",
                    )?
                    .execute(params![sid, digest])?;
                }
            }
        }
    }
    if let Some(approvals) = delta.approvals {
        let present = session_exists(db, root, &approvals.session_id)?;
        if !present {
            if !has_filters {
                return Err(Error::Invalid("mirror session does not exist"));
            }
            if list_changed {
                advance_list_revision(db, root)?;
            }
            return Ok(needs_reconcile);
        }
        db.prepare_cached("DELETE FROM mirror_approvals WHERE root_id=?1 AND session_id=?2")?
            .execute(params![root, approvals.session_id])?;
        for approval in approvals.entries {
            db.prepare_cached("INSERT INTO mirror_approvals VALUES (?1,?2,?3,?4,?5)")?
                .execute(params![
                    root,
                    approval.request_id,
                    approvals.session_id,
                    approval.summary,
                    approval.created_at_ms
                ])?;
        }
        list_changed |= db.execute(
            "UPDATE mirror_sessions SET pending_approvals_count=(SELECT COUNT(*) FROM mirror_approvals
             WHERE root_id=?1 AND session_id=?2) WHERE root_id=?1 AND session_id=?2
             AND pending_approvals_count!=(SELECT COUNT(*) FROM mirror_approvals WHERE root_id=?1 AND session_id=?2)",
            params![root, approvals.session_id],
        )? != 0;
    }
    if list_changed {
        advance_list_revision(db, root)?;
    }
    Ok(needs_reconcile)
}

fn coverage(
    db: &Connection,
    hosts: Vec<MirrorHost>,
) -> rusqlite::Result<BTreeMap<String, MirrorCoverage>> {
    let mut roots = db.prepare_cached(
        "SELECT mirror_enabled,last_synced_at_ms FROM mirror_roots WHERE root_id=?1",
    )?;
    hosts
        .into_iter()
        .map(|host| {
            let (mirror_enabled, last_synced_at_ms) = roots
                .query_row([host.root_id.as_str()], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .optional()?
                .unwrap_or_default();
            let key = host.root_id.as_str().to_owned();
            Ok((
                key,
                MirrorCoverage {
                    root_id: host.root_id,
                    display_name: host.display_name,
                    online: host.online,
                    mirror_enabled,
                    last_synced_at_ms,
                },
            ))
        })
        .collect()
}

pub(in crate::maka_server) fn logical_projects(
    db: &Connection,
    hosts: Vec<MirrorHost>,
) -> DbResult<MirrorProjects> {
    let coverage = coverage(db, hosts)?;
    let mut groups = BTreeMap::<String, LogicalProject>::new();
    let mut independent = Vec::new();
    let mut projects = db.prepare_cached(
        "SELECT root_id, project_id, name, path, repo_identity, updated_at_ms
         FROM mirror_projects ORDER BY root_id, project_id",
    )?;
    let mut rows = projects.query([])?;
    while let Some(row) = rows.next()? {
        let root: String = row.get(0)?;
        let Some(source) = coverage.get(&root) else {
            continue;
        };
        let checkout = MirrorCheckout {
            project: MirrorProject {
                project_id: row.get(1)?,
                name: row.get(2)?,
                path: row.get(3)?,
                repo_identity: row.get(4)?,
                updated_at_ms: row.get(5)?,
            },
            source: source.clone(),
        };
        if let Some(identity) = &checkout.project.repo_identity {
            groups
                .entry(identity.clone())
                .or_insert_with(|| LogicalProject {
                    repo_identity: Some(identity.clone()),
                    checkouts: Vec::new(),
                })
                .checkouts
                .push(checkout);
        } else {
            independent.push(LogicalProject {
                repo_identity: None,
                checkouts: vec![checkout],
            });
        }
    }
    Ok(MirrorProjects {
        projects: groups.into_values().chain(independent).collect(),
        coverage: coverage.into_values().collect(),
    })
}

fn session_kind(value: u8) -> rusqlite::Result<MirrorSessionKind> {
    match value {
        0 => Ok(MirrorSessionKind::Agent),
        1 => Ok(MirrorSessionKind::Room),
        _ => Err(rusqlite::Error::InvalidQuery),
    }
}

fn session(row: &Row<'_>, index: usize) -> rusqlite::Result<MirrorSession> {
    let activity = match row.get::<_, u8>(index + 4)? {
        0 => MirrorActivity::Idle,
        1 => MirrorActivity::Working,
        2 => MirrorActivity::Waiting,
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    Ok(MirrorSession {
        session_id: row.get(index)?,
        project_id: row.get(index + 1)?,
        title: row.get(index + 2)?,
        kind: session_kind(row.get(index + 3)?)?,
        activity,
        archived: row.get(index + 5)?,
        pending_approvals_count: row.get(index + 6)?,
        updated_at_ms: row.get(index + 7)?,
    })
}

pub(in crate::maka_server) fn list_sessions(
    db: &Connection,
    filter: MirrorSessionFilter,
    hosts: Vec<MirrorHost>,
) -> DbResult<MirrorSessions> {
    let revision: Option<String> = match filter.root_id.as_ref() {
        Some(root) => db
            .query_row(
                "SELECT list_revision FROM mirror_roots WHERE root_id=?1",
                [root.as_str()],
                |row| row.get(0),
            )
            .optional()?,
        None => Some(db.query_row(
            "SELECT revision FROM mirror_list_revision WHERE singleton=1",
            [],
            |row| row.get(0),
        )?),
    };
    let revision = revision
        .as_deref()
        .map(Uuid::parse_str)
        .transpose()
        .map_err(|error| Error::Internal(error.into()))?
        .unwrap_or(Uuid::nil());
    if filter
        .cursor
        .as_ref()
        .is_some_and(|cursor| cursor.revision != revision)
    {
        return Err(Error::Conflict(
            "mirror session cursor expired; restart pagination",
        ));
    }
    let coverage = coverage(db, hosts)?;
    let limit = limit(filter.limit);
    let mut sql = String::from(
        "SELECT s.root_id,s.session_id,s.project_id,s.title,s.kind,s.activity,
        s.archived,s.pending_approvals_count,s.updated_at_ms FROM mirror_sessions s",
    );
    let mut args = Vec::<rusqlite::types::Value>::new();
    if let Some(identity) = filter.repo_identity {
        sql.push_str(
            " JOIN mirror_projects p ON p.root_id=s.root_id AND p.project_id=s.project_id
            WHERE p.repo_identity=?",
        );
        args.push(identity.into());
    } else {
        sql.push_str(" WHERE TRUE");
    }
    if let Some(root) = filter.root_id {
        sql.push_str(" AND s.root_id=?");
        args.push(String::from(root).into());
    }
    if let Some(cursor) = filter.cursor {
        sql.push_str(
            " AND (s.updated_at_ms<? OR (s.updated_at_ms=? AND (s.root_id,s.session_id)>(?,?)))",
        );
        let updated = i64::try_from(cursor.updated_at_ms)
            .map_err(|_| Error::Invalid("invalid mirror cursor timestamp"))?;
        args.extend([
            updated.into(),
            updated.into(),
            String::from(cursor.root_id).into(),
            cursor.session_id.into(),
        ]);
    }
    sql.push_str(" ORDER BY s.updated_at_ms DESC,s.root_id,s.session_id LIMIT ?");
    args.push(i64::from(limit + 1).into());
    let mut statement = db.prepare_cached(&sql)?;
    let rows = statement.query_map(rusqlite::params_from_iter(args), |row| {
        Ok((row.get::<_, String>(0)?, session(row, 1)?))
    })?;
    let mut sessions = Vec::new();
    for row in rows {
        let (root, session) = row?;
        if let Some(source) = coverage.get(&root) {
            sessions.push(MirrorSessionEntry {
                root_id: source.root_id.clone(),
                session,
            });
        }
    }
    let next_cursor = if sessions.len() > limit as usize {
        sessions.pop();
        sessions.last().map(|entry| MirrorSessionCursor {
            revision,
            root_id: entry.root_id.clone(),
            session_id: entry.session.session_id.clone(),
            updated_at_ms: entry.session.updated_at_ms,
        })
    } else {
        None
    };
    Ok(MirrorSessions {
        sessions,
        next_cursor,
        coverage: coverage.into_values().collect(),
    })
}

fn limit(limit: Option<u32>) -> u32 {
    limit.unwrap_or(50).clamp(1, 200)
}

pub(in crate::maka_server) fn search(
    db: &Connection,
    query: &str,
    requested_limit: Option<u32>,
    hosts: Vec<MirrorHost>,
) -> DbResult<MirrorSearch> {
    let coverage = coverage(db, hosts)?;
    let (literal, terms) = blocks::search_query(query);
    let mut hits = Vec::new();
    let max_hits = limit(requested_limit) as usize;
    if !literal.is_empty() {
        let mut statement = db.prepare_cached(
            "SELECT rowid FROM mirror_messages_fts
             WHERE mirror_messages_fts MATCH ?1
             ORDER BY rank, rowid",
        )?;
        let mut rows = statement.query([&literal])?;
        while hits.len() < max_hits
            && let Some(row) = rows.next()?
        {
            let rowid: i64 = row.get(0)?;
            if rowid < 0 {
                let sid = -rowid;
                let Some((root, session_id, kind, title)) = db
                    .prepare_cached(
                        "SELECT root_id, session_id, kind, title FROM mirror_sessions WHERE id=?1",
                    )?
                    .query_row([sid], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, u8>(2)?,
                            r.get::<_, String>(3)?,
                        ))
                    })
                    .optional()?
                else {
                    continue;
                };
                if let Some(source) = coverage.get(&root) {
                    let snippet = blocks::build_snippet(&title, &terms);
                    hits.push(MirrorSearchHit {
                        root_id: source.root_id.clone(),
                        session_id,
                        kind: session_kind(kind)?,
                        title,
                        snippet,
                    });
                }
            } else {
                let Some((root, session_id, kind, title, encoding, logical_bytes, payload)) = db
                    .prepare_cached(
                        "SELECT s.root_id, s.session_id, s.kind, s.title, b.encoding, b.logical_bytes, b.payload
                         FROM mirror_message_blocks b
                         JOIN mirror_sessions s ON s.id = b.session_row_id
                         WHERE b.id = ?1",
                    )?
                    .query_row([rowid], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, u8>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, i64>(4)?,
                            r.get::<_, Option<i64>>(5)?,
                            r.get::<_, Vec<u8>>(6)?,
                        ))
                    })
                    .optional()?
                else {
                    continue;
                };
                if let Some(source) = coverage.get(&root) {
                    let parts = blocks::decode_block(payload, encoding, logical_bytes)?;
                    let Some(snippet) = blocks::snippet_from_parts(&parts, &terms, &literal) else {
                        continue;
                    };
                    hits.push(MirrorSearchHit {
                        root_id: source.root_id.clone(),
                        session_id,
                        kind: session_kind(kind)?,
                        title,
                        snippet,
                    });
                }
            }
        }
    }
    Ok(MirrorSearch {
        hits,
        coverage: coverage.into_values().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_search_returns_the_same_hits_for_canonically_equivalent_queries() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("mirror/schema.sql")).unwrap();
        let root_id = "a".repeat(64);
        db.execute(
            "INSERT INTO mirror_roots VALUES (?1, 'cursor', 1000, 1, 'revision')",
            [&root_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO mirror_sessions (
                id, root_id, session_id, title, kind, activity, archived,
                pending_approvals_count, updated_at_ms
             ) VALUES (1, ?1, 'session', 'Plan: cafetería', 0, 0, 0, 0, 1000)",
            [&root_id],
        )
        .unwrap();
        blocks::upsert_history_parts(
            &db,
            1,
            vec![MirrorMessagePart {
                message: MirrorMessage {
                    message_id: "message".into(),
                    sequence: 1,
                    role: "user".into(),
                    body_text: "Lunch in the cafetería.".into(),
                    created_at_ms: Some(1000),
                },
                offset: 0,
            }],
            None,
        )
        .unwrap();

        let snippets = |query| {
            let hosts = vec![MirrorHost {
                root_id: serde_json::from_value(serde_json::json!(root_id)).unwrap(),
                display_name: "Mirrored host".into(),
                online: false,
            }];
            let mut snippets: Vec<_> = search(&db, query, None, hosts)
                .unwrap()
                .hits
                .into_iter()
                .map(|hit| hit.snippet)
                .collect();
            snippets.sort();
            snippets
        };

        let composed = snippets("cafetería");
        assert_eq!(composed, ["Lunch in the [cafetería].", "Plan: [cafetería]"]);
        assert!(snippets("unrelated").is_empty());
        assert_eq!(
            snippets("cafeteri\u{0301}a"),
            composed,
            "canonically equivalent queries must return the same title and message snippets"
        );
    }

    #[test]
    fn mirror_search_matches_both_hangul_spellings_on_an_existing_read_only_index() {
        let cases = [
            ("한글", "한글"),
            ("한글", "한글"),
            ("한글", "한글"),
            ("한글", "한글"),
            ("café한글", "cafe\u{0301}한글"),
        ];
        let actual: Vec<_> = cases
            .iter()
            .map(|&(indexed, query)| {
                let (_dir, db) = read_only_search_index(&[("session", indexed, &[indexed])]);
                let mut snippets: Vec<_> = search_hits(&db, query, None)
                    .into_iter()
                    .map(|(_, snippet)| snippet)
                    .collect();
                snippets.sort();
                (indexed, query, snippets)
            })
            .collect();
        let expected: Vec<_> = cases
            .into_iter()
            .map(|(indexed, query)| {
                (
                    indexed,
                    query,
                    vec![
                        format!("Message: [{indexed}]"),
                        format!("Title: [{indexed}]"),
                    ],
                )
            })
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn mirror_search_ranks_and_limits_hangul_matches_once_per_index_row() {
        let (_dir, db) = read_only_search_index(&[
            ("composed", "한글", &["한글"]),
            ("decomposed", "한글", &["한글 한글"]),
        ]);
        let all = search_hits(&db, "한글", None);
        let mut sorted = all.clone();
        sorted.sort();
        assert_eq!(
            sorted,
            [
                ("composed".into(), "Message: [한글]".into()),
                ("composed".into(), "Title: [한글]".into()),
                ("decomposed".into(), "Message: [한글] [한글]".into()),
                ("decomposed".into(), "Title: [한글]".into()),
            ]
        );
        for query in ["한글", "한글"] {
            assert_eq!(search_hits(&db, query, None), all);
            assert_eq!(search_hits(&db, query, Some(1)), all[..1]);
            assert_eq!(search_hits(&db, query, Some(3)), all[..3]);
        }
    }

    #[test]
    fn mirror_search_requires_all_hangul_terms_in_one_message() {
        let (_dir, db) = read_only_search_index(&[
            ("mixed", "unrelated", &["한글 검색"]),
            ("split", "unrelated", &["한글", "검색"]),
            ("partial", "unrelated", &["한글"]),
        ]);
        assert_eq!(
            search_hits(&db, "한글 검색", None),
            [("mixed".into(), "Message: [한글] [검색]".into())]
        );
        assert!(
            search(&db, "한글 검색", None, vec![])
                .unwrap()
                .hits
                .is_empty()
        );
    }

    #[test]
    fn mirror_search_retains_original_tokens_changed_by_nfc() {
        let (_legacy_dir, legacy) = read_only_search_index(&[("legacy", "豈", &["豈"])]);
        let mut legacy_hits = search_hits(&legacy, "豈", None);
        legacy_hits.sort();
        assert_eq!(
            legacy_hits,
            [
                ("legacy".into(), "Message: [豈]".into()),
                ("legacy".into(), "Title: [豈]".into()),
            ]
        );

        let (_mixed_dir, mixed) = read_only_search_index(&[
            ("legacy", "unrelated", &["豈 needle"]),
            ("normalized", "unrelated", &["豈 needle"]),
            ("both", "unrelated", &["豈 豈 needle"]),
            ("split", "unrelated", &["豈", "needle"]),
            ("longer", "unrelated", &["豈豈 needle"]),
        ]);
        let hits = search_hits(&mixed, "豈 needle", None);
        assert_eq!(search_hits(&mixed, "豈 needle", Some(1)), hits[..1]);
        let mut sorted = hits;
        sorted.sort();
        assert_eq!(
            sorted,
            [
                ("both".into(), "Message: [豈] [豈] [needle]".into()),
                ("legacy".into(), "Message: [豈] [needle]".into()),
                ("normalized".into(), "Message: [豈] [needle]".into()),
            ]
        );
    }

    #[test]
    fn mirror_search_keeps_alphabetic_combining_marks_out_of_raw_fts_alternatives() {
        let (_dir, db) = read_only_search_index(&[("session", "unrelated", &["ᾳβ"])]);
        assert_eq!(
            search_hits(&db, "α\u{0345}β", None),
            [("session".into(), "Message: [ᾳβ]".into())]
        );
    }

    fn read_only_search_index(
        sessions: &[(&str, &str, &[&str])],
    ) -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mirror.sqlite");
        let db = open_database(&path).unwrap();
        let root_id = "a".repeat(64);
        db.execute(
            "INSERT INTO mirror_roots VALUES (?1, 'cursor', 1000, 1, 'revision')",
            [&root_id],
        )
        .unwrap();
        for (index, &(session_id, title, messages)) in sessions.iter().enumerate() {
            let rowid = index as i64 + 1;
            db.execute(
                "INSERT INTO mirror_sessions (
                    id, root_id, session_id, title, kind, activity, archived,
                    pending_approvals_count, updated_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, 0, 0, 0, 0, 1000)",
                params![rowid, root_id, session_id, format!("Title: {title}")],
            )
            .unwrap();
            let parts = messages
                .iter()
                .enumerate()
                .map(|(index, text)| MirrorMessagePart {
                    message: MirrorMessage {
                        message_id: format!("message-{index}"),
                        sequence: index as u64 + 1,
                        role: "user".into(),
                        body_text: format!("Message: {text}"),
                        created_at_ms: Some(1000),
                    },
                    offset: 0,
                })
                .collect();
            blocks::upsert_history_parts(&db, rowid, parts, None).unwrap();
        }
        drop(db);
        let db =
            Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        (dir, db)
    }

    fn search_hits(db: &Connection, query: &str, limit: Option<u32>) -> Vec<(String, String)> {
        search(
            db,
            query,
            limit,
            vec![MirrorHost {
                root_id: serde_json::from_value(serde_json::json!("a".repeat(64))).unwrap(),
                display_name: "Mirrored host".into(),
                online: false,
            }],
        )
        .unwrap()
        .hits
        .into_iter()
        .map(|hit| (hit.session_id, hit.snippet))
        .collect()
    }

    #[test]
    fn v1_mirror_migrates_in_place_to_v2_and_blocks_cross_message_false_hits() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("mirror.sqlite");

        // Seed a realistic v1 mirror database with roots, sessions, messages, and applied outbox ops.
        {
            let db = Connection::open(&db_path).unwrap();
            db.execute_batch(
                "CREATE TABLE mirror_list_revision (singleton INTEGER PRIMARY KEY CHECK (singleton = 1), revision TEXT NOT NULL) STRICT;
                 INSERT INTO mirror_list_revision VALUES (1, 'rev-1');
                 CREATE TABLE mirror_roots (
                     root_id TEXT PRIMARY KEY,
                     synced_cursor TEXT NOT NULL,
                     last_synced_at_ms INTEGER NOT NULL,
                     mirror_enabled INTEGER NOT NULL,
                     list_revision TEXT NOT NULL
                 ) STRICT;
                 CREATE TABLE mirror_projects (
                     root_id TEXT NOT NULL REFERENCES mirror_roots ON DELETE CASCADE,
                     project_id TEXT NOT NULL,
                     name TEXT NOT NULL,
                     path TEXT,
                     repo_identity TEXT,
                     updated_at_ms INTEGER NOT NULL,
                     PRIMARY KEY (root_id, project_id)
                 ) WITHOUT ROWID, STRICT;
                 CREATE TABLE mirror_sessions (
                     id INTEGER PRIMARY KEY,
                     root_id TEXT NOT NULL REFERENCES mirror_roots ON DELETE CASCADE,
                     session_id TEXT NOT NULL,
                     project_id TEXT,
                     title TEXT NOT NULL,
                     kind INTEGER NOT NULL CHECK (kind IN (0, 1)),
                     activity INTEGER NOT NULL CHECK (activity IN (0, 1, 2)),
                     archived INTEGER NOT NULL,
                     pending_approvals_count INTEGER NOT NULL,
                     updated_at_ms INTEGER NOT NULL,
                     history_revision TEXT NOT NULL DEFAULT 'hrev-1',
                     UNIQUE (root_id, session_id)
                 ) STRICT;
                 CREATE TABLE mirror_messages (
                     id INTEGER PRIMARY KEY,
                     root_id TEXT NOT NULL,
                     session_id TEXT NOT NULL,
                     sequence INTEGER NOT NULL CHECK (sequence >= 0),
                     source_message_id TEXT NOT NULL,
                     body_offset INTEGER NOT NULL,
                     role TEXT NOT NULL,
                     body_text TEXT NOT NULL,
                     created_at_ms INTEGER,
                     UNIQUE (root_id, session_id, sequence),
                     FOREIGN KEY (root_id, session_id) REFERENCES mirror_sessions(root_id, session_id) ON DELETE CASCADE
                 ) STRICT;
                 CREATE TABLE mirror_approvals (
                     root_id TEXT NOT NULL,
                     request_id TEXT NOT NULL,
                     session_id TEXT NOT NULL,
                     summary TEXT NOT NULL,
                     created_at_ms INTEGER NOT NULL,
                     PRIMARY KEY (root_id, request_id),
                     FOREIGN KEY (root_id, session_id) REFERENCES mirror_sessions(root_id, session_id) ON DELETE CASCADE
                 ) WITHOUT ROWID, STRICT;
                 CREATE TABLE mirror_applied_ops (op_id INTEGER PRIMARY KEY) STRICT;
                 CREATE VIRTUAL TABLE mirror_messages_fts USING fts5(root_id UNINDEXED, session_id UNINDEXED, title, body_text, tokenize='unicode61');
                 INSERT INTO mirror_roots VALUES('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'cur-42', 1000, 1, 'lrev-1');
                 INSERT INTO mirror_sessions(id, root_id, session_id, project_id, title, kind, activity, archived, pending_approvals_count, updated_at_ms)
                 VALUES(1, 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'sess-1', NULL, 'Offline session', 0, 0, 0, 0, 2000);
                 INSERT INTO mirror_messages(root_id, session_id, sequence, source_message_id, body_offset, role, body_text, created_at_ms)
                 VALUES
                   ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'sess-1', 0, 'm1', 0, 'user', 'alpha_only_token here', 1001),
                   ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'sess-1', 1, 'm2', 0, 'assistant', 'beta_only_token there', 1002),
                   ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'sess-1', 2, 'm3', 0, 'assistant', 'gamma_token and delta_token together', 1003),
                   ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'sess-1', 3, 'm4', 0, 'assistant', 'cafe' || char(769) || 'ine earlier', 1004),
                   ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'sess-1', 4, 'm5', 0, 'user', 'un café au lait', 1005);
                 INSERT INTO mirror_applied_ops VALUES(99);
                 PRAGMA user_version = 1;",
            )
            .unwrap();
        }

        // Open with v2 open_database: must upgrade in place without wiping roots, messages, or applied ops.
        let db = open_database(&db_path).unwrap();
        let ver: u32 = db
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(ver, 3);

        let root_id_hex = "a".repeat(64);
        let cursor: String = db
            .query_row(
                "SELECT synced_cursor FROM mirror_roots WHERE root_id=?1",
                [&root_id_hex],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cursor, "cur-42");

        let op_kept: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM mirror_applied_ops WHERE op_id=99",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(op_kept, 1);

        let mk_hosts = || {
            vec![MirrorHost {
                root_id: serde_json::from_value(serde_json::Value::String(root_id_hex.clone()))
                    .unwrap(),
                display_name: "Offline Host".into(),
                online: false,
            }]
        };

        // Cross-message AND query across two separate messages in the same block must NOT match.
        let cross = search(
            &db,
            "alpha_only_token beta_only_token",
            Some(10),
            mk_hosts(),
        )
        .unwrap();
        assert!(
            cross.hits.is_empty(),
            "cross-message block match must be filtered out, got {:?}",
            cross.hits
        );

        // Same-message AND query MUST match cleanly.
        let single = search(&db, "gamma_token delta_token", Some(10), mk_hosts()).unwrap();
        assert_eq!(single.hits.len(), 1);
        assert_eq!(single.hits[0].session_id, "sess-1");

        // Diacritic-folded unicode61 query ("cafe" matching "un café") MUST pick the actual
        // unicode61-matching message ("un café au lait") instead of "cafe\u{0301}ine earlier".
        let accented = search(&db, "cafe", Some(10), mk_hosts()).unwrap();
        assert_eq!(accented.hits.len(), 1);
        assert_eq!(accented.hits[0].session_id, "sess-1");
        assert!(
            accented.hits[0].snippet.contains("café"),
            "expected unicode61-matching message snippet, got {:?}",
            accented.hits[0].snippet
        );

        let av: i64 = db
            .pragma_query_value(None, "auto_vacuum", |r| r.get(0))
            .unwrap();
        let ps: i64 = db
            .pragma_query_value(None, "page_size", |r| r.get(0))
            .unwrap();
        let free: i64 = db
            .pragma_query_value(None, "freelist_count", |r| r.get(0))
            .unwrap();
        assert_eq!(av, 1, "v1->v2 upgrade must enable FULL auto_vacuum");
        assert_eq!(ps, 16384, "v1->v2 upgrade must rewrite to 16 KiB pages");
        assert_eq!(free, 0, "v1->v2 upgrade must VACUUM freelist pages");
    }

    #[test]
    fn open_database_reclaims_excess_freelist_on_existing_v2_mirror() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mirror.sqlite");

        // Simulate an already-upgraded v2 mirror.sqlite with auto_vacuum=0 and >32 MiB of freelist.
        {
            let db = Connection::open(&path).unwrap();
            db.pragma_update(None, "journal_mode", "DELETE").unwrap();
            db.pragma_update(None, "auto_vacuum", "NONE").unwrap();
            db.pragma_update(None, "page_size", 4096).unwrap();
            db.execute_batch(include_str!("mirror/schema.sql")).unwrap();
            db.execute_batch(
                "CREATE TABLE mirror_bloat (id INTEGER PRIMARY KEY, pad BLOB NOT NULL);",
            )
            .unwrap();
            let blob = vec![0xA5u8; 64 * 1024];
            {
                let tx = db.unchecked_transaction().unwrap();
                for i in 0..640i64 {
                    tx.execute(
                        "INSERT INTO mirror_bloat(id, pad) VALUES (?1, ?2)",
                        params![i, &blob],
                    )
                    .unwrap();
                }
                tx.commit().unwrap();
            }
            db.execute_batch("DROP TABLE mirror_bloat;").unwrap();
            let free: i64 = db
                .pragma_query_value(None, "freelist_count", |r| r.get(0))
                .unwrap();
            assert!(
                free * 4096 >= 36 * 1024 * 1024,
                "precondition: expected >=36 MiB freelist, got {} bytes",
                free * 4096
            );
        }
        let size_before = std::fs::metadata(&path).unwrap().len();
        assert!(size_before >= 36 * 1024 * 1024);

        let db = open_database(&path).unwrap();
        let size_after = std::fs::metadata(&path).unwrap().len();
        let av: i64 = db
            .pragma_query_value(None, "auto_vacuum", |r| r.get(0))
            .unwrap();
        let ps: i64 = db
            .pragma_query_value(None, "page_size", |r| r.get(0))
            .unwrap();
        let free: i64 = db
            .pragma_query_value(None, "freelist_count", |r| r.get(0))
            .unwrap();

        assert!(
            size_after < 2 * 1024 * 1024,
            "reopening v2 mirror with >32 MiB freelist must shrink file on disk: before={size_before}, after={size_after}"
        );
        assert_eq!(av, 1, "must enable FULL auto_vacuum");
        assert_eq!(ps, 16384, "must migrate page_size to 16 KiB");
        assert_eq!(free, 0, "freelist must be fully reclaimed");

        // Verify runtime deletions shrink the file automatically under auto_vacuum=FULL without VACUUM.
        db.execute_batch(
            "CREATE TABLE mirror_runtime_bloat (id INTEGER PRIMARY KEY, pad BLOB NOT NULL);",
        )
        .unwrap();
        let pad = vec![0x5Au8; 64 * 1024];
        {
            let tx = db.unchecked_transaction().unwrap();
            for i in 0..64i64 {
                tx.execute(
                    "INSERT INTO mirror_runtime_bloat(id, pad) VALUES (?1, ?2)",
                    params![i, &pad],
                )
                .unwrap();
            }
            tx.commit().unwrap();
        }
        let grown = std::fs::metadata(&path).unwrap().len();
        assert!(grown >= 4 * 1024 * 1024);
        db.execute_batch("DROP TABLE mirror_runtime_bloat;")
            .unwrap();
        let shrunk = std::fs::metadata(&path).unwrap().len();
        assert!(
            shrunk + 3 * 1024 * 1024 <= grown,
            "auto_vacuum=FULL must shrink mirror.sqlite automatically on runtime delete: grown={grown}, shrunk={shrunk}"
        );
    }

    #[test]
    fn open_database_upgrades_incremental_16k_mirror_to_full_without_vacuum() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mirror_inc.sqlite");

        {
            let db = Connection::open(&path).unwrap();
            db.pragma_update(None, "journal_mode", "DELETE").unwrap();
            db.pragma_update(None, "page_size", 16384).unwrap();
            db.pragma_update(None, "auto_vacuum", "INCREMENTAL")
                .unwrap();
            db.execute_batch(include_str!("mirror/schema.sql")).unwrap();
            db.execute_batch(
                "CREATE TABLE mirror_inc_bloat (id INTEGER PRIMARY KEY, pad BLOB NOT NULL);",
            )
            .unwrap();
            let blob = vec![0x33u8; 64 * 1024];
            let tx = db.unchecked_transaction().unwrap();
            for i in 0..32i64 {
                tx.execute(
                    "INSERT INTO mirror_inc_bloat(id, pad) VALUES (?1, ?2)",
                    params![i, &blob],
                )
                .unwrap();
            }
            tx.commit().unwrap();
        }

        let db = open_database(&path).unwrap();
        let av: i64 = db
            .pragma_query_value(None, "auto_vacuum", |r| r.get(0))
            .unwrap();
        assert_eq!(
            av, 1,
            "existing 16 KiB INCREMENTAL mirror must switch to FULL on open"
        );
        let grown = std::fs::metadata(&path).unwrap().len();
        db.execute_batch("DROP TABLE mirror_inc_bloat;").unwrap();
        let shrunk = std::fs::metadata(&path).unwrap().len();
        assert!(
            shrunk + 1024 * 1024 <= grown,
            "upgraded mirror must shrink on delete without VACUUM: grown={grown}, shrunk={shrunk}"
        );
    }

    #[test]
    fn v2_mirror_migrates_in_place_to_v3_and_tracks_completed_source_digests() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("mirror_v2.sqlite");
        let root_hex = "c".repeat(64);
        let root_id: RegisteredRootId =
            serde_json::from_value(serde_json::Value::String(root_hex.clone())).unwrap();

        // Seed a v2 mirror database (without history_source_digest) containing an existing session.
        {
            let db = Connection::open(&db_path).unwrap();
            db.pragma_update(None, "journal_mode", "DELETE").unwrap();
            db.pragma_update(None, "foreign_keys", true).unwrap();
            const FROZEN_V2_SCHEMA: &str = r#"CREATE TABLE mirror_list_revision (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    revision TEXT NOT NULL
) STRICT;
INSERT INTO mirror_list_revision VALUES (1, lower(hex(randomblob(16))));

CREATE TABLE mirror_roots (
    root_id TEXT PRIMARY KEY,
    synced_cursor TEXT NOT NULL,
    last_synced_at_ms INTEGER NOT NULL,
    mirror_enabled INTEGER NOT NULL,
    list_revision TEXT NOT NULL
) STRICT;
CREATE TABLE mirror_projects (
    root_id TEXT NOT NULL REFERENCES mirror_roots ON DELETE CASCADE,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    path TEXT,
    repo_identity TEXT,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (root_id, project_id)
) WITHOUT ROWID, STRICT;
CREATE INDEX mirror_project_identity ON mirror_projects(repo_identity) WHERE repo_identity IS NOT NULL;
CREATE TABLE mirror_sessions (
    id INTEGER PRIMARY KEY,
    root_id TEXT NOT NULL REFERENCES mirror_roots ON DELETE CASCADE,
    session_id TEXT NOT NULL,
    project_id TEXT,
    title TEXT NOT NULL,
    kind INTEGER NOT NULL CHECK (kind IN (0, 1)),
    activity INTEGER NOT NULL CHECK (activity IN (0, 1, 2)),
    archived INTEGER NOT NULL,
    pending_approvals_count INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    history_revision TEXT NOT NULL DEFAULT (lower(hex(randomblob(16)))),
    message_count INTEGER NOT NULL DEFAULT 0 CHECK (message_count >= 0),
    body_bytes INTEGER NOT NULL DEFAULT 0 CHECK (body_bytes >= 0),
    UNIQUE (root_id, session_id)
) STRICT;
CREATE INDEX mirror_session_project ON mirror_sessions(root_id, project_id, updated_at_ms DESC, session_id);
CREATE INDEX mirror_session_timeline ON mirror_sessions(updated_at_ms DESC, root_id, session_id);
CREATE INDEX mirror_session_root_timeline ON mirror_sessions(root_id, updated_at_ms DESC, session_id);
CREATE TABLE mirror_message_blocks (
    id INTEGER PRIMARY KEY,
    session_row_id INTEGER NOT NULL REFERENCES mirror_sessions(id) ON DELETE CASCADE,
    first_seq INTEGER NOT NULL CHECK (first_seq >= 0),
    last_seq INTEGER NOT NULL CHECK (last_seq >= first_seq),
    part_count INTEGER NOT NULL CHECK (part_count > 0),
    body_bytes INTEGER NOT NULL CHECK (body_bytes >= 0),
    first_source_id TEXT NOT NULL,
    last_source_id TEXT NOT NULL,
    distinct_sources INTEGER NOT NULL CHECK (distinct_sources >= 0),
    encoding INTEGER NOT NULL CHECK (encoding IN (0, 1, 2, 3)),
    logical_bytes INTEGER,
    payload BLOB NOT NULL,
    UNIQUE (session_row_id, first_seq)
) STRICT;
CREATE INDEX mirror_message_blocks_session_last
    ON mirror_message_blocks(session_row_id, last_seq);
CREATE TABLE mirror_approvals (
    root_id TEXT NOT NULL,
    request_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    summary TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (root_id, request_id),
    FOREIGN KEY (root_id, session_id) REFERENCES mirror_sessions(root_id, session_id) ON DELETE CASCADE
) WITHOUT ROWID, STRICT;
CREATE INDEX mirror_approval_session ON mirror_approvals(root_id, session_id, created_at_ms, request_id);
CREATE VIRTUAL TABLE mirror_messages_fts USING fts5(
    title, body_text, content='', contentless_delete=1, detail=none, tokenize='unicode61'
);
INSERT INTO mirror_messages_fts(mirror_messages_fts, rank) VALUES('secure-delete', 1);
-- Negative FTS rowids hold session titles; positive rowids hold compressed message blocks.
CREATE TRIGGER mirror_title_insert AFTER INSERT ON mirror_sessions BEGIN
    INSERT INTO mirror_messages_fts(rowid, title, body_text)
    VALUES(-new.id, new.title, '');
END;
CREATE TRIGGER mirror_title_update AFTER UPDATE OF title ON mirror_sessions WHEN old.title<>new.title BEGIN
    DELETE FROM mirror_messages_fts WHERE rowid=-old.id;
    INSERT INTO mirror_messages_fts(rowid, title, body_text)
    VALUES(-new.id, new.title, '');
END;
CREATE TRIGGER mirror_title_delete AFTER DELETE ON mirror_sessions BEGIN
    DELETE FROM mirror_messages_fts WHERE rowid=-old.id;
END;
PRAGMA user_version = 2;
"#;
            db.execute_batch(FROZEN_V2_SCHEMA).unwrap();
            db.execute(
                "INSERT INTO mirror_roots VALUES (?1, ?2, 100, 1, 'r1')",
                params![&root_hex, Uuid::new_v4().to_string()],
            )
            .unwrap();
            db.execute(
                "INSERT INTO mirror_sessions (root_id, session_id, title, kind, activity, archived, pending_approvals_count, updated_at_ms)
                 VALUES (?1, 'sess-legacy', 'Legacy', 0, 0, 0, 0, 100)",
                params![&root_hex],
            )
            .unwrap();
            let sid = db.last_insert_rowid();
            blocks::upsert_history_parts(
                &db,
                sid,
                vec![MirrorMessagePart {
                    message: MirrorMessage {
                        message_id: "m1".into(),
                        sequence: 1,
                        role: "user".into(),
                        body_text: "legacybody".into(),
                        created_at_ms: Some(101),
                    },
                    offset: 0,
                }],
                Some(1),
            )
            .unwrap();
        }

        let mut db = open_database(&db_path).unwrap();
        let ver: u32 = db
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(ver, 3);

        let policy = MirrorSyncPolicy::default();
        let synced = sync(&db, &root_id, None, MirrorSyncPolicy::default()).unwrap();
        assert!(synced.supports_history_digests);
        let inv = synced.inventory.unwrap();
        assert_eq!(inv.session_ids, vec!["sess-legacy".to_owned()]);
        assert!(inv.history_digests.is_empty());
        let mut cur = synced.cursor;

        let push_history = |db: &mut Connection,
                            cur: &mut Option<Uuid>,
                            messages: Vec<MirrorMessagePart>,
                            truncate_after: Option<u64>,
                            source_digest: Option<&str>| {
            let next = Uuid::new_v4();
            let tx = db.transaction().unwrap();
            let res = apply_push(
                &tx,
                &root_id,
                MirrorPush::Update {
                    previous_cursor: *cur,
                    cursor: next,
                    delta: Box::new(MirrorDelta {
                        history: Some(MirrorHistory {
                            session_id: "sess-legacy".into(),
                            messages,
                            truncate_after,
                            source_digest: source_digest.map(str::to_owned),
                        }),
                        ..Default::default()
                    }),
                },
                &policy,
            )
            .unwrap();
            assert!(matches!(res, MirrorPushed::Applied { cursor } if cursor == next));
            tx.commit().unwrap();
            *cur = Some(next);
        };

        let msg = |seq: u64, body: &str| MirrorMessagePart {
            message: MirrorMessage {
                message_id: format!("m{seq}"),
                sequence: seq,
                role: "user".into(),
                body_text: body.into(),
                created_at_ms: Some(100 + seq),
            },
            offset: 0,
        };

        let rev_before: String = db
            .query_row(
                "SELECT history_revision FROM mirror_sessions WHERE session_id='sess-legacy'",
                [],
                |r| r.get(0),
            )
            .unwrap();

        // Non-final batch (truncate_after=None) must never record a completed digest.
        push_history(
            &mut db,
            &mut cur,
            vec![msg(1, "legacybody")],
            None,
            Some("ignored"),
        );
        assert!(
            sync(&db, &root_id, None, MirrorSyncPolicy::default())
                .unwrap()
                .inventory
                .unwrap()
                .history_digests
                .is_empty()
        );

        // Final batch matching existing blocks records the completed digest without bumping history_revision.
        push_history(
            &mut db,
            &mut cur,
            vec![msg(1, "legacybody")],
            Some(1),
            Some("digest-v1"),
        );
        let rev_after_same: String = db
            .query_row(
                "SELECT history_revision FROM mirror_sessions WHERE session_id='sess-legacy'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rev_after_same, rev_before);
        let inv = sync(&db, &root_id, None, MirrorSyncPolicy::default())
            .unwrap()
            .inventory
            .unwrap();
        assert_eq!(
            inv.history_digests.get("sess-legacy").map(String::as_str),
            Some("digest-v1")
        );

        // Non-final batch that mutates content clears the completed digest atomically.
        push_history(
            &mut db,
            &mut cur,
            vec![msg(2, "second")],
            None,
            Some("premature"),
        );
        assert!(
            sync(&db, &root_id, None, MirrorSyncPolicy::default())
                .unwrap()
                .inventory
                .unwrap()
                .history_digests
                .is_empty()
        );

        // Final batch commits the new digest.
        push_history(
            &mut db,
            &mut cur,
            vec![msg(2, "second")],
            Some(2),
            Some("digest-v2"),
        );
        let inv = sync(&db, &root_id, None, MirrorSyncPolicy::default())
            .unwrap()
            .inventory
            .unwrap();
        assert_eq!(
            inv.history_digests.get("sess-legacy").map(String::as_str),
            Some("digest-v2")
        );

        // Legacy client overwrite without source_digest clears the digest.
        push_history(
            &mut db,
            &mut cur,
            vec![msg(2, "second-legacy")],
            Some(2),
            None,
        );
        assert!(
            sync(&db, &root_id, None, MirrorSyncPolicy::default())
                .unwrap()
                .inventory
                .unwrap()
                .history_digests
                .is_empty()
        );
    }

    #[test]
    fn transcript_paginates_oversized_multipart_messages_and_rejects_oversized_single_part() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open_database(&dir.path().join("mirror_transcript.sqlite")).unwrap();
        let root_id: RegisteredRootId =
            serde_json::from_value(serde_json::Value::String("d".repeat(64))).unwrap();
        let policy = MirrorSyncPolicy::default();
        let mut cur: Option<Uuid> = None;
        let mut push = |db: &mut Connection, delta: MirrorDelta| {
            let next = Uuid::new_v4();
            let tx = db.transaction().unwrap();
            let res = apply_push(
                &tx,
                &root_id,
                MirrorPush::Update {
                    previous_cursor: cur,
                    cursor: next,
                    delta: Box::new(delta),
                },
                &policy,
            )
            .unwrap();
            assert!(matches!(res, MirrorPushed::Applied { cursor } if cursor == next));
            tx.commit().unwrap();
            cur = Some(next);
        };
        let part = |message_id: &str, sequence: u64, offset: u64, body: String| MirrorMessagePart {
            message: MirrorMessage {
                message_id: message_id.into(),
                sequence,
                role: "assistant".into(),
                body_text: body,
                created_at_ms: Some(1_000 + sequence),
            },
            offset,
        };

        let mut parts = vec![part("m-before", 1, 0, "before".into())];
        let mut expected_large = String::new();
        for idx in 0..5u64 {
            let piece = format!("{:03}-{}", idx, "x".repeat(296));
            assert_eq!(piece.len(), 300);
            parts.push(part("m-large", 2 + idx, idx * 300, piece.clone()));
            expected_large.push_str(&piece);
        }
        parts.push(part("m-after", 7, 0, "after".into()));

        push(
            &mut db,
            MirrorDelta {
                sessions: vec![
                    MirrorSession {
                        session_id: "sess-multi".into(),
                        project_id: None,
                        title: "Multi".into(),
                        kind: MirrorSessionKind::Agent,
                        activity: MirrorActivity::Idle,
                        archived: false,
                        pending_approvals_count: 0,
                        updated_at_ms: 1_000,
                    },
                    MirrorSession {
                        session_id: "sess-single-too-big".into(),
                        project_id: None,
                        title: "TooBig".into(),
                        kind: MirrorSessionKind::Agent,
                        activity: MirrorActivity::Idle,
                        archived: false,
                        pending_approvals_count: 0,
                        updated_at_ms: 1_000,
                    },
                ],
                history: Some(MirrorHistory {
                    session_id: "sess-multi".into(),
                    messages: parts,
                    truncate_after: Some(7),
                    source_digest: Some("d1".into()),
                }),
                ..Default::default()
            },
        );
        push(
            &mut db,
            MirrorDelta {
                history: Some(MirrorHistory {
                    session_id: "sess-single-too-big".into(),
                    messages: vec![part("m-huge", 1, 0, "z".repeat(2000))],
                    truncate_after: Some(1),
                    source_digest: Some("d2".into()),
                }),
                ..Default::default()
            },
        );

        let limits = crate::maka_server::MakaServerLimits {
            mirror_transcript_bytes: std::num::NonZeroUsize::new(1200).unwrap(),
            mirror_transcript_rows: std::num::NonZeroU32::new(3).unwrap(),
            ..Default::default()
        };

        let mut cursor = None;
        let mut pages = Vec::new();
        loop {
            let page = transcript::get_session_transcript(
                &db,
                root_id.clone(),
                "sess-multi",
                true,
                cursor,
                None,
                limits,
            )
            .unwrap();
            let encoded = serde_json::to_vec(&page).unwrap().len();
            assert!(
                encoded <= limits.mirror_transcript_bytes.get(),
                "page exceeded byte_limit: {encoded} > {}",
                limits.mirror_transcript_bytes.get()
            );
            cursor = page.next_cursor.clone();
            pages.push(page);
            if cursor.is_none() {
                break;
            }
            assert!(pages.len() <= 10, "pagination did not terminate");
        }

        // Page 1 stops cleanly before splitting m-large while earlier messages already fit.
        assert_eq!(pages[0].messages.len(), 1);
        assert_eq!(pages[0].messages[0].message_id, "m-before");

        let all_messages: Vec<_> = pages.iter().flat_map(|p| &p.messages).collect();
        let ids: std::collections::BTreeSet<_> =
            all_messages.iter().map(|m| m.message_id.as_str()).collect();
        assert_eq!(
            ids.len(),
            all_messages.len(),
            "continuation message_ids must be unique"
        );

        let large_fragments: Vec<_> = all_messages
            .iter()
            .filter(|m| m.message_id == "m-large" || m.message_id.starts_with("m-large#"))
            .collect();
        assert!(
            large_fragments.len() >= 2,
            "oversized message must span multiple pages"
        );
        assert_eq!(large_fragments[0].message_id, "m-large");
        let reconstructed: String = large_fragments
            .iter()
            .map(|m| m.body_text.as_str())
            .collect();
        assert_eq!(reconstructed, expected_large);
        assert_eq!(all_messages.last().unwrap().message_id, "m-after");
        assert_eq!(all_messages.last().unwrap().body_text, "after");

        // A final 3-part message that fits without a cursor must succeed even when part1/part1+2 + cursor exceed byte_limit.
        push(
            &mut db,
            MirrorDelta {
                sessions: vec![
                    MirrorSession {
                        session_id: "sess-tight-final".into(),
                        project_id: None,
                        title: "Tight".into(),
                        kind: MirrorSessionKind::Agent,
                        activity: MirrorActivity::Idle,
                        archived: false,
                        pending_approvals_count: 0,
                        updated_at_ms: 1_000,
                    },
                    MirrorSession {
                        session_id: "sess-tight-rollback".into(),
                        project_id: None,
                        title: "Rollback".into(),
                        kind: MirrorSessionKind::Agent,
                        activity: MirrorActivity::Idle,
                        archived: false,
                        pending_approvals_count: 0,
                        updated_at_ms: 1_000,
                    },
                ],
                history: Some(MirrorHistory {
                    session_id: "sess-tight-final".into(),
                    messages: vec![
                        part("m-tight", 1, 0, "a".repeat(300)),
                        part("m-tight", 2, 300, "b".into()),
                        part("m-tight", 3, 301, "c".into()),
                    ],
                    truncate_after: Some(3),
                    source_digest: Some("d3".into()),
                }),
                ..Default::default()
            },
        );
        let full_tight = transcript::get_session_transcript(
            &db,
            root_id.clone(),
            "sess-tight-final",
            true,
            None,
            None,
            limits,
        )
        .unwrap();
        let exact_tight_bytes = serde_json::to_vec(&full_tight).unwrap().len();
        let mut tight_limits = limits;
        tight_limits.mirror_transcript_bytes =
            std::num::NonZeroUsize::new(exact_tight_bytes + 5).unwrap();
        let tight_page = transcript::get_session_transcript(
            &db,
            root_id.clone(),
            "sess-tight-final",
            true,
            None,
            None,
            tight_limits,
        )
        .unwrap();
        assert_eq!(tight_page.messages.len(), 1);
        assert_eq!(tight_page.messages[0].body_text.len(), 302);
        assert!(tight_page.next_cursor.is_none());

        // When a 2-part message enters the cursor margin and another message follows, it rolls back to part 1 + cursor.
        push(
            &mut db,
            MirrorDelta {
                history: Some(MirrorHistory {
                    session_id: "sess-tight-rollback".into(),
                    messages: vec![
                        part("m-rb", 1, 0, "p".repeat(150)),
                        part("m-rb", 2, 150, "q".repeat(150)),
                        part("m-tail", 3, 0, "tail".into()),
                    ],
                    truncate_after: Some(3),
                    source_digest: Some("d4".into()),
                }),
                ..Default::default()
            },
        );
        let rb_page1 = transcript::get_session_transcript(
            &db,
            root_id.clone(),
            "sess-tight-rollback",
            true,
            None,
            None,
            tight_limits,
        )
        .unwrap();
        assert!(
            serde_json::to_vec(&rb_page1).unwrap().len()
                <= tight_limits.mirror_transcript_bytes.get()
        );
        assert_eq!(rb_page1.messages.len(), 1);
        assert_eq!(rb_page1.messages[0].message_id, "m-rb");
        assert_eq!(rb_page1.messages[0].body_text.len(), 150);
        let rb_cursor = rb_page1
            .next_cursor
            .clone()
            .expect("rollback page must have cursor");
        let rb_page2 = transcript::get_session_transcript(
            &db,
            root_id.clone(),
            "sess-tight-rollback",
            true,
            Some(rb_cursor),
            None,
            tight_limits,
        )
        .unwrap();
        assert_eq!(rb_page2.messages.len(), 2);
        assert_eq!(rb_page2.messages[0].message_id, "m-rb#150");
        assert_eq!(rb_page2.messages[0].body_text.len(), 150);
        assert_eq!(rb_page2.messages[1].message_id, "m-tail");
        assert!(rb_page2.next_cursor.is_none());

        // A single part that cannot fit on an empty page still returns TooLarge (HTTP 413).
        let err = transcript::get_session_transcript(
            &db,
            root_id,
            "sess-single-too-big",
            true,
            None,
            None,
            limits,
        )
        .unwrap_err();
        assert!(
            matches!(err, Error::TooLarge(_)),
            "expected TooLarge, got {err:?}"
        );
    }
}
