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

//! Root reclaims content nominated by committed domain releases, recompresses
//! legacy raw `contents` rows in bounded batches outside the write lock, and
//! compacts the resulting free pages back to the OS.

use super::EventLog;
use crate::content::{
    RECOMPRESS_DEFAULT_BATCH_BYTES, RecompressCandidates, apply_recompressed_batch,
    compress_candidates, compress_oversized_candidate, fetch_recompress_candidates,
    packs::{
        PACK_MIN_LOGICAL_BACKGROUND, PACK_MIN_ROWS_BACKGROUND, PackBacklogEstimate, PackCandidates,
        apply_pack, build_pack, delete_orphan_pack_ids, fetch_pack_candidates,
        list_orphan_pack_ids, probe_pack_backlog_high_water,
    },
};
use std::time::Duration;
use tokio::{sync::oneshot, time::Instant};
use tokio_util::sync::CancellationToken;

const PENDING_RELEASE_BATCH_LIMIT: usize = 512;
const BACKGROUND_COALESCE_WINDOW: Duration = Duration::from_millis(250);
const BACKGROUND_BUSY_RETRY_DELAY: Duration = Duration::from_millis(250);
const BACKGROUND_MAX_DEFER_WINDOW: Duration = Duration::from_secs(2);
const PACK_BACKLOG_HIGH_WATER_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy)]
struct MaintenancePolicy {
    coalesce_window: Duration,
    busy_retry_delay: Duration,
    max_defer_window: Duration,
    pack_backlog_high_water_bytes: usize,
    pack_min_rows: usize,
    pack_min_logical_bytes: usize,
}

impl Default for MaintenancePolicy {
    fn default() -> Self {
        Self {
            coalesce_window: BACKGROUND_COALESCE_WINDOW,
            busy_retry_delay: BACKGROUND_BUSY_RETRY_DELAY,
            max_defer_window: BACKGROUND_MAX_DEFER_WINDOW,
            pack_backlog_high_water_bytes: PACK_BACKLOG_HIGH_WATER_BYTES,
            pack_min_rows: PACK_MIN_ROWS_BACKGROUND,
            pack_min_logical_bytes: PACK_MIN_LOGICAL_BACKGROUND,
        }
    }
}

pub(super) async fn maintain(
    log: &EventLog,
    ready: oneshot::Receiver<()>,
    stop: CancellationToken,
) {
    tokio::select! {
        biased;
        () = stop.cancelled() => {},
        () = async {
            if ready.await.is_ok() {
                collect_with_policy(log, &stop, MaintenancePolicy::default()).await;
            }
        } => {},
    }
    // Dropping a pending collector only cancels its observer. Already accepted
    // SQL jobs still drain on their original actors before Root releases authority.
}

struct BackgroundState {
    pending: bool,
    first_deferred_at: Option<Instant>,
    next_at: Option<Instant>,
    try_vacuum: bool,
    backlog: PackBacklogEstimate,
}

impl BackgroundState {
    fn startup() -> Self {
        Self {
            pending: true,
            first_deferred_at: None,
            next_at: None,
            try_vacuum: true,
            backlog: PackBacklogEstimate::default(),
        }
    }

    fn schedule_coalesced(&mut self, policy: MaintenancePolicy) {
        let now = Instant::now();
        let start = *self.first_deferred_at.get_or_insert(now);
        self.pending = true;
        self.next_at = Some((now + policy.coalesce_window).min(start + policy.max_defer_window));
        self.try_vacuum = true;
    }

    fn defer_within_cap(&mut self, now: Instant, policy: MaintenancePolicy) {
        let start = *self.first_deferred_at.get_or_insert(now);
        self.next_at = Some((now + policy.busy_retry_delay).min(start + policy.max_defer_window));
    }

    fn pace_after_busy_step(&mut self, policy: MaintenancePolicy) {
        let after = Instant::now();
        self.first_deferred_at = Some(after);
        self.next_at = Some(after + policy.busy_retry_delay);
    }

    fn clear_after_done(&mut self) {
        self.pending = false;
        self.first_deferred_at = None;
        self.next_at = None;
        self.try_vacuum = true;
        self.backlog.reset();
    }

    fn fail(&mut self, error: crate::StoreError) {
        // A later release or reopen resumes the durable work.
        eprintln!("Root material compaction failed: {error}");
        self.pending = false;
        self.first_deferred_at = None;
        self.next_at = None;
        self.backlog.reset();
    }
}

async fn collect_with_policy(log: &EventLog, stop: &CancellationToken, policy: MaintenancePolicy) {
    let mut releases = log.commits.subscribe_material_releases();
    let mut urgent_pending = true;
    let mut bg = BackgroundState::startup();

    loop {
        if stop.is_cancelled() {
            return;
        }

        let new_release = releases.has_changed().unwrap_or(false);
        if urgent_pending || new_release {
            releases.borrow_and_update();
            urgent_pending = false;
            if new_release {
                bg.schedule_coalesced(policy);
            }
            match drain_pending_releases(log, stop).await {
                Ok(drained_any) if drained_any => bg.try_vacuum = true,
                Ok(_) => {}
                Err(error) => bg.fail(error),
            }
            if stop.is_cancelled() {
                return;
            }
            if releases.has_changed().unwrap_or(false) {
                continue;
            }
        }

        if bg.pending {
            let now = Instant::now();
            if bg.next_at.is_none_or(|deadline| now >= deadline) {
                let foreground_busy = log.connection.in_flight_writes() > 0;
                let defer_expired = bg.first_deferred_at.is_some_and(|start| {
                    now.saturating_duration_since(start) >= policy.max_defer_window
                });

                let high_water = if foreground_busy && !defer_expired {
                    match check_pack_backlog_high_water(
                        log,
                        &mut bg.backlog,
                        policy.pack_backlog_high_water_bytes,
                    )
                    .await
                    {
                        Ok(high) => high,
                        Err(error) => {
                            bg.fail(error);
                            continue;
                        }
                    }
                } else {
                    false
                };

                if foreground_busy && !defer_expired && !high_water {
                    bg.defer_within_cap(now, policy);
                } else if foreground_busy && !defer_expired && high_water {
                    match run_pack_only_step(log, policy, &mut bg.try_vacuum, &mut bg.backlog).await
                    {
                        Ok(_) => bg.defer_within_cap(Instant::now(), policy),
                        Err(error) => bg.fail(error),
                    }
                } else {
                    match run_background_step(
                        log,
                        stop,
                        policy,
                        &mut bg.try_vacuum,
                        &mut bg.backlog,
                    )
                    .await
                    {
                        Ok(true) if foreground_busy => bg.pace_after_busy_step(policy),
                        Ok(true) => {
                            bg.first_deferred_at = None;
                            bg.next_at = None;
                        }
                        Ok(false) => bg.clear_after_done(),
                        Err(error) => bg.fail(error),
                    }
                }
            }
        }

        if stop.is_cancelled() {
            return;
        }
        if releases.has_changed().unwrap_or(false) {
            continue;
        }

        if let Some(deadline) = bg.next_at.filter(|_| bg.pending) {
            tokio::select! {
                biased;
                () = stop.cancelled() => return,
                changed = releases.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    urgent_pending = true;
                    bg.schedule_coalesced(policy);
                }
                () = tokio::time::sleep_until(deadline) => {}
            }
        } else if bg.pending {
            continue;
        } else {
            tokio::select! {
                biased;
                () = stop.cancelled() => return,
                changed = releases.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    urgent_pending = true;
                    bg.schedule_coalesced(policy);
                }
            }
        }
    }
}

async fn drain_pending_releases(
    log: &EventLog,
    stop: &CancellationToken,
) -> Result<bool, crate::StoreError> {
    let has_pending = log
        .connection
        .read(|connection| {
            let pending: bool = connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM pending_content_releases)",
                [],
                |row| row.get(0),
            )?;
            Ok(pending)
        })
        .await?;
    if !has_pending {
        return Ok(false);
    }

    let mut drained_any = false;
    loop {
        if stop.is_cancelled() {
            return Ok(drained_any);
        }
        let deleted = log
            .connection
            .run(|connection| {
                let tx = rusqlite::Transaction::new_unchecked(
                    connection,
                    rusqlite::TransactionBehavior::Immediate,
                )?;
                let deleted = tx.execute(
                    "WITH batch AS MATERIALIZED (SELECT content_id FROM pending_content_releases ORDER BY content_id LIMIT ?1)
                     DELETE FROM pending_content_releases WHERE content_id IN (SELECT content_id FROM batch)",
                    [PENDING_RELEASE_BATCH_LIMIT as i64],
                )?;
                tx.commit().map_err(crate::StoreError::CommitUnknown)?;
                Ok(deleted)
            })
            .await?;
        if deleted > 0 {
            drained_any = true;
        }
        if deleted < PENDING_RELEASE_BATCH_LIMIT {
            return Ok(drained_any);
        }
    }
}

async fn check_pack_backlog_high_water(
    log: &EventLog,
    backlog: &mut PackBacklogEstimate,
    high_water_bytes: usize,
) -> Result<bool, crate::StoreError> {
    let mut estimate = *backlog;
    let (updated, high_water) = log
        .connection
        .read(move |connection| {
            let high = probe_pack_backlog_high_water(connection, &mut estimate, high_water_bytes)?;
            Ok((estimate, high))
        })
        .await?;
    *backlog = updated;
    Ok(high_water)
}

enum BackgroundAction {
    Done,
    IncrementalVacuum,
    Recompress(RecompressCandidates),
    SweepOrphanPacks(Vec<i64>),
    Pack(PackCandidates),
}

enum VacuumOutcome {
    Empty,
    Reclaimed,
    Stalled,
}

async fn run_pack_only_step(
    log: &EventLog,
    policy: MaintenancePolicy,
    try_vacuum: &mut bool,
    backlog: &mut PackBacklogEstimate,
) -> Result<bool, crate::StoreError> {
    let candidates = log
        .connection
        .read(move |connection| {
            fetch_pack_candidates(
                connection,
                policy.pack_min_rows,
                policy.pack_min_logical_bytes,
            )
        })
        .await?;
    let Some(candidates) = candidates else {
        backlog.reset();
        return Ok(false);
    };
    apply_pack_candidates(log, candidates, try_vacuum, backlog).await
}

async fn run_background_step(
    log: &EventLog,
    stop: &CancellationToken,
    policy: MaintenancePolicy,
    try_vacuum: &mut bool,
    backlog: &mut PackBacklogEstimate,
) -> Result<bool, crate::StoreError> {
    let check_vacuum = *try_vacuum;
    // Complete all SQLite read probes and release the reader snapshot before
    // CPU compression, reader barriers, or sleeping so WAL checkpoints never pin.
    let action = log
        .connection
        .read(move |connection| {
            if check_vacuum {
                let free: i64 =
                    connection.query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
                if free > 0 {
                    return Ok(BackgroundAction::IncrementalVacuum);
                }
            }
            if let Some(candidates) =
                fetch_recompress_candidates(connection, RECOMPRESS_DEFAULT_BATCH_BYTES)?
            {
                return Ok(BackgroundAction::Recompress(candidates));
            }
            let orphan_ids = list_orphan_pack_ids(connection, 256)?;
            if !orphan_ids.is_empty() {
                return Ok(BackgroundAction::SweepOrphanPacks(orphan_ids));
            }
            match fetch_pack_candidates(
                connection,
                policy.pack_min_rows,
                policy.pack_min_logical_bytes,
            )? {
                Some(candidates) => Ok(BackgroundAction::Pack(candidates)),
                None => Ok(BackgroundAction::Done),
            }
        })
        .await?;

    let candidates = match action {
        BackgroundAction::Done => return Ok(false),
        BackgroundAction::IncrementalVacuum => {
            let outcome = log
                .connection
                .run(|connection| {
                    let free: i64 =
                        connection.query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
                    if free <= 0 {
                        return Ok(VacuumOutcome::Empty);
                    }
                    let mode: i64 =
                        connection.query_row("PRAGMA auto_vacuum", [], |row| row.get(0))?;
                    if mode != 2 {
                        return Err(crate::StoreError::UnsupportedDatabase);
                    }
                    incremental_vacuum(connection, 2048)?;
                    let remaining: i64 =
                        connection.query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
                    Ok(if remaining < free {
                        VacuumOutcome::Reclaimed
                    } else {
                        VacuumOutcome::Stalled
                    })
                })
                .await?;
            match outcome {
                VacuumOutcome::Reclaimed | VacuumOutcome::Empty => return Ok(true),
                VacuumOutcome::Stalled => {
                    *try_vacuum = false;
                    return Ok(true);
                }
            }
        }
        BackgroundAction::Pack(candidates) => {
            return apply_pack_candidates(log, candidates, try_vacuum, backlog).await;
        }
        BackgroundAction::SweepOrphanPacks(orphan_ids) => {
            log.connection.wait_reader_barrier().await?;
            let deleted = log
                .connection
                .run(move |connection| delete_orphan_pack_ids(connection, &orphan_ids))
                .await?;
            if deleted > 0 {
                *try_vacuum = true;
            }
            return Ok(deleted > 0);
        }
        BackgroundAction::Recompress(candidates) => candidates,
    };

    let prepared = match candidates {
        RecompressCandidates::Batch {
            rows,
            next_cursor,
            target_max_id,
        } => tokio::task::spawn_blocking(move || {
            compress_candidates(rows, next_cursor, target_max_id)
        })
        .await
        .map_err(|err| crate::StoreError::Io(std::io::Error::other(err)))??,
        RecompressCandidates::Oversized {
            id,
            content_sha256,
            raw_len,
            next_cursor,
            target_max_id,
        } => {
            let cancel = stop.clone();
            log.connection
                .read(move |connection| {
                    compress_oversized_candidate(
                        connection,
                        id,
                        content_sha256,
                        raw_len,
                        next_cursor,
                        target_max_id,
                        Some(&cancel),
                    )
                })
                .await?
        }
    };

    let report = log
        .connection
        .run(move |connection| apply_recompressed_batch(connection, prepared))
        .await?;
    if report.recompressed > 0 {
        *try_vacuum = true;
    }
    Ok(!stop.is_cancelled())
}

async fn apply_pack_candidates(
    log: &EventLog,
    candidates: PackCandidates,
    try_vacuum: &mut bool,
    backlog: &mut PackBacklogEstimate,
) -> Result<bool, crate::StoreError> {
    let advance_cursor = candidates.next_cursor;
    let candidate_logical_bytes = candidates.logical_bytes;
    let prepared = tokio::task::spawn_blocking(move || build_pack(candidates))
        .await
        .map_err(|err| crate::StoreError::Io(std::io::Error::other(err)))??;
    let report = log
        .connection
        .run(move |connection| apply_pack(connection, prepared, advance_cursor))
        .await?;
    backlog.on_pack_applied(advance_cursor, candidate_logical_bytes);
    if report.packed_rows > 0 {
        *try_vacuum = true;
    }
    Ok(!report.done || report.packed_rows > 0)
}

/// Drain all rows yielded by `PRAGMA incremental_vacuum(pages)`.
///
/// SQLite yields one `SQLITE_ROW` per freed page; `Connection::execute_batch` only steps
/// once and therefore reclaims at most a single page per call instead of `pages`.
pub(super) fn incremental_vacuum(
    connection: &rusqlite::Connection,
    pages: u32,
) -> Result<(), crate::StoreError> {
    let mut stmt = connection.prepare(&format!("PRAGMA incremental_vacuum({pages})"))?;
    let mut rows = stmt.query([])?;
    while rows.next()?.is_some() {}
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ROOT_MIGRATIONS, content,
        root_store::OpenPurpose,
        writeback::{Notification, Prepared, Statement},
    };
    use sha2::{Digest, Sha256};
    use std::sync::Arc;

    struct NotifyMaterialReleased;

    impl Statement for NotifyMaterialReleased {
        type Value = ();
        type Output = ();

        fn execute(
            &self,
            _connection: &rusqlite::Connection,
        ) -> Result<Prepared<Self::Value>, crate::StoreError> {
            Ok(Prepared {
                value: (),
                notification: Notification::MATERIAL_RELEASED,
                changed: false,
            })
        }

        fn committed(value: Self::Value) -> Self::Output {
            value
        }

        fn isolated_rejection(_error: &crate::StoreError) -> bool {
            false
        }
    }

    async fn open_test_log(dir: &tempfile::TempDir) -> Arc<EventLog> {
        let db_path = dir.path().join("runtime.db");
        Arc::new(
            EventLog::open_owned(&db_path, None, OpenPurpose::Execution, ROOT_MIGRATIONS)
                .await
                .unwrap(),
        )
    }

    async fn insert_packable_loose_rows(
        log: &EventLog,
        count: usize,
        payload_repeat: usize,
    ) -> Vec<(i64, Vec<u8>)> {
        log.connection
            .run(move |conn| {
                let tx = conn.transaction()?;
                let mut inserted = Vec::with_capacity(count);
                for i in 0..count {
                    let mut raw = format!(
                        r#"{{"kind":"tool_output","session":"s-{:03}","step":{i},"body":""#,
                        i % 16
                    )
                    .into_bytes();
                    for j in 0..payload_repeat {
                        raw.extend_from_slice(
                            format!("segment-{j:03}-row-{i:04}-repeated-json-payload-").as_bytes(),
                        );
                    }
                    raw.extend_from_slice(br#""}"#);
                    let digest = format!("sha256:{}", hex::encode(Sha256::digest(&raw)));
                    let id = content::put(&tx, &digest, &raw)?;
                    inserted.push((id, raw));
                }
                tx.commit()?;
                Ok(inserted)
            })
            .await
            .unwrap()
    }

    async fn insert_pending_releases(log: &EventLog, count: usize) -> Vec<i64> {
        log.connection
            .run(move |conn| {
                let tx = conn.transaction()?;
                let mut ids = Vec::with_capacity(count);
                for i in 0..count {
                    let raw = format!("ephemeral-prompt-release-{i:04}-{}", "p".repeat(1024))
                        .into_bytes();
                    let digest = format!("sha256:{}", hex::encode(Sha256::digest(&raw)));
                    let id = content::put(&tx, &digest, &raw)?;
                    tx.execute(
                        "INSERT INTO pending_content_releases(content_id) VALUES (?1)",
                        [id],
                    )?;
                    ids.push(id);
                }
                tx.commit()?;
                Ok(ids)
            })
            .await
            .unwrap()
    }

    async fn pack_and_loose_counts(log: &EventLog) -> (i64, i64, i64) {
        log.connection
            .read(|conn| {
                let packs: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM content_packs WHERE owned_by_apps = 0",
                    [],
                    |r| r.get(0),
                )?;
                let loose: i64 =
                    conn.query_row("SELECT COUNT(*) FROM loose_contents", [], |r| r.get(0))?;
                let pending: i64 =
                    conn.query_row("SELECT COUNT(*) FROM pending_content_releases", [], |r| {
                        r.get(0)
                    })?;
                Ok((packs, loose, pending))
            })
            .await
            .unwrap()
    }

    async fn assert_rows_readable(log: &EventLog, rows: &[(i64, Vec<u8>)]) {
        let sample: Vec<(i64, Vec<u8>)> = rows.iter().step_by(25).cloned().collect();
        log.connection
            .read(move |conn| {
                for (id, expected) in sample {
                    let actual: Vec<u8> = conn.query_row(
                        "SELECT maka_content_bytes(payload, encoding) FROM contents WHERE id = ?1",
                        [id],
                        |r| r.get(0),
                    )?;
                    assert_eq!(actual, expected, "content row {id} must decode identically");
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    async fn wait_until<F, Fut>(timeout: Duration, mut predicate: F) -> bool
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if predicate().await {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        predicate().await
    }

    #[tokio::test]
    async fn foreground_busy_yields_pack_while_pending_releases_drain_and_idle_converges() {
        let dir = tempfile::tempdir().unwrap();
        let log = open_test_log(&dir).await;
        let packable = insert_packable_loose_rows(&log, 300, 12).await;
        let released_ids = insert_pending_releases(&log, 12).await;

        // Hold one foreground writer permit so in_flight_writes() > 0 while the writer
        // actor itself remains completely unblocked.
        let busy_permit = log.connection.acquire_write_permit_for_test().await;
        assert!(log.connection.in_flight_writes() > 0);

        let stop = CancellationToken::new();
        let policy = MaintenancePolicy {
            coalesce_window: Duration::from_millis(40),
            busy_retry_delay: Duration::from_millis(40),
            max_defer_window: Duration::from_secs(10),
            pack_backlog_high_water_bytes: 16 * 1024 * 1024,
            pack_min_rows: PACK_MIN_ROWS_BACKGROUND,
            pack_min_logical_bytes: PACK_MIN_LOGICAL_BACKGROUND,
        };
        let worker_log = Arc::clone(&log);
        let worker_stop = stop.clone();
        let worker = tokio::spawn(async move {
            collect_with_policy(&worker_log, &worker_stop, policy).await;
        });

        log.connection
            .write(NotifyMaterialReleased, log.commits.notice())
            .await
            .unwrap();

        // Urgent pending_content_releases must drain immediately even while foreground is busy.
        let drained = wait_until(Duration::from_secs(2), || async {
            let (_, _, pending) = pack_and_loose_counts(&log).await;
            pending == 0
        })
        .await;
        assert!(drained, "pending_content_releases must drain without defer");

        let remaining_released: i64 = log
            .connection
            .read(move |conn| {
                let mut count = 0i64;
                for id in released_ids {
                    let exists: i64 =
                        conn.query_row("SELECT COUNT(*) FROM contents WHERE id = ?1", [id], |r| {
                            r.get(0)
                        })?;
                    count += exists;
                }
                Ok(count)
            })
            .await
            .unwrap();
        assert_eq!(
            remaining_released, 0,
            "unreferenced released rows must be deleted"
        );

        // Wait several retry windows while foreground stays busy: pack must continue yielding.
        tokio::time::sleep(Duration::from_millis(160)).await;
        let (packs_while_busy, loose_while_busy, _) = pack_and_loose_counts(&log).await;
        assert_eq!(
            packs_while_busy, 0,
            "pack must yield while foreground writes are in flight"
        );
        assert_eq!(loose_while_busy, 300);

        // A new release arriving mid-defer must still drain pending_content_releases immediately
        // while keeping pack deferred.
        let mid_defer_released = insert_pending_releases(&log, 6).await;
        log.connection
            .write(NotifyMaterialReleased, log.commits.notice())
            .await
            .unwrap();
        let mid_drained = wait_until(Duration::from_secs(2), || async {
            let (_, _, pending) = pack_and_loose_counts(&log).await;
            pending == 0
        })
        .await;
        assert!(
            mid_drained,
            "mid-defer pending_content_releases must drain immediately"
        );
        let mid_remaining: i64 = log
            .connection
            .read(move |conn| {
                let mut count = 0i64;
                for id in mid_defer_released {
                    let exists: i64 =
                        conn.query_row("SELECT COUNT(*) FROM contents WHERE id = ?1", [id], |r| {
                            r.get(0)
                        })?;
                    count += exists;
                }
                Ok(count)
            })
            .await
            .unwrap();
        assert_eq!(mid_remaining, 0);
        tokio::time::sleep(Duration::from_millis(120)).await;
        let (packs_still_busy, loose_still_busy, _) = pack_and_loose_counts(&log).await;
        assert_eq!(
            packs_still_busy, 0,
            "pack must stay yielded while foreground remains busy"
        );
        assert_eq!(loose_still_busy, 300);

        // Release foreground load with NO new notification: background maintenance must converge.
        drop(busy_permit);
        let converged = wait_until(Duration::from_secs(5), || async {
            let (packs, loose, _) = pack_and_loose_counts(&log).await;
            packs >= 1 && loose == 0
        })
        .await;
        assert!(
            converged,
            "pack must converge once foreground becomes idle without new notifications"
        );
        assert_rows_readable(&log, &packable).await;

        stop.cancel();
        worker.await.unwrap();
        log.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn max_defer_window_converges_pack_under_sustained_foreground_load_and_release_bursts() {
        let dir = tempfile::tempdir().unwrap();
        let log = open_test_log(&dir).await;
        let packable = insert_packable_loose_rows(&log, 300, 12).await;

        let busy_permit = log.connection.acquire_write_permit_for_test().await;
        let stop = CancellationToken::new();
        let policy = MaintenancePolicy {
            coalesce_window: Duration::from_millis(40),
            busy_retry_delay: Duration::from_millis(40),
            max_defer_window: Duration::from_millis(200),
            pack_backlog_high_water_bytes: 16 * 1024 * 1024,
            pack_min_rows: PACK_MIN_ROWS_BACKGROUND,
            pack_min_logical_bytes: PACK_MIN_LOGICAL_BACKGROUND,
        };
        let worker_log = Arc::clone(&log);
        let worker_stop = stop.clone();
        let worker = tokio::spawn(async move {
            collect_with_policy(&worker_log, &worker_stop, policy).await;
        });

        // Continuously fire MATERIAL_RELEASED faster than coalesce_window to prove max_defer_window
        // is anchored to first_deferred_at and cannot be starved forever.
        let notifier_log = Arc::clone(&log);
        let notifier_stop = CancellationToken::new();
        let notifier_cancel = notifier_stop.clone();
        let notifier = tokio::spawn(async move {
            while !notifier_cancel.is_cancelled() {
                let _ = notifier_log
                    .connection
                    .write(NotifyMaterialReleased, notifier_log.commits.notice())
                    .await;
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        });

        let packed = wait_until(Duration::from_secs(3), || async {
            let (packs, _, _) = pack_and_loose_counts(&log).await;
            packs >= 1
        })
        .await;
        notifier_stop.cancel();
        notifier.await.unwrap();
        drop(busy_permit);

        assert!(
            packed,
            "max_defer_window must force packing under sustained foreground load"
        );
        assert_rows_readable(&log, &packable).await;

        stop.cancel();
        worker.await.unwrap();
        log.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn pack_backlog_high_water_triggers_pack_before_max_defer_under_foreground_load() {
        let dir = tempfile::tempdir().unwrap();
        let log = open_test_log(&dir).await;
        // 300 rows * ~4 KiB logical each ~= 1.2 MiB logical, exceeding the 512 KiB test high-water.
        let packable = insert_packable_loose_rows(&log, 300, 80).await;

        let busy_permit = log.connection.acquire_write_permit_for_test().await;
        let stop = CancellationToken::new();
        let policy = MaintenancePolicy {
            coalesce_window: Duration::from_millis(40),
            busy_retry_delay: Duration::from_millis(40),
            max_defer_window: Duration::from_secs(30),
            pack_backlog_high_water_bytes: 512 * 1024,
            pack_min_rows: PACK_MIN_ROWS_BACKGROUND,
            pack_min_logical_bytes: PACK_MIN_LOGICAL_BACKGROUND,
        };
        let worker_log = Arc::clone(&log);
        let worker_stop = stop.clone();
        let worker = tokio::spawn(async move {
            collect_with_policy(&worker_log, &worker_stop, policy).await;
        });

        log.connection
            .write(NotifyMaterialReleased, log.commits.notice())
            .await
            .unwrap();

        let packed = wait_until(Duration::from_secs(3), || async {
            let (packs, _, _) = pack_and_loose_counts(&log).await;
            packs >= 1
        })
        .await;
        drop(busy_permit);

        assert!(
            packed,
            "pack backlog high-water must trigger packing before max_defer_window expires"
        );
        assert_rows_readable(&log, &packable).await;

        stop.cancel();
        worker.await.unwrap();
        log.shutdown().await.unwrap();
    }
}
