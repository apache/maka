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

use super::*;
use crate::maka_server::{directory, mirror};
use axum::{
    extract::{Path, RawQuery},
    routing::{delete, get, post, put},
};
use std::{collections::BTreeSet, future::Future};

async fn deadline<T>(operation: impl Future<Output = ApiResult<T>>) -> ApiResult<T> {
    tokio::time::timeout(Duration::from_secs(15), operation)
        .await
        .map_err(|_| Error::Unavailable("storage operation deadline exceeded"))?
}

async fn compact_deadline<T>(operation: impl Future<Output = ApiResult<T>>) -> ApiResult<T> {
    tokio::time::timeout(Duration::from_secs(60), operation)
        .await
        .map_err(|_| Error::Unavailable("storage compaction deadline exceeded"))?
}

pub(super) fn router() -> Router<Api> {
    Router::new()
        .route("/api/v1/storage", get(overview))
        .route("/api/v1/storage/policy/preview", post(preview_policy))
        .route("/api/v1/storage/policy", put(update_policy))
        .route("/api/v1/storage/hosts/{root_id}/pause", post(pause_host))
        .route("/api/v1/storage/hosts/{root_id}", delete(delete_host))
        .route("/api/v1/storage/prune-orphans", post(prune_orphans))
        .route("/api/v1/storage/sessions/exclude", post(exclude_session))
        .route("/api/v1/storage/sessions/restore", post(restore_session))
        .route("/api/v1/storage/compact", post(compact))
        .layer(DefaultBodyLimit::max(64 * 1024))
}

async fn overview(State(api): State<Api>, headers: HeaderMap) -> ApiResult<Json<StorageOverview>> {
    let token = TokenHash::new(bearer(&headers)?);
    deadline(async move {
        let dir_path = api.store.db_path().to_owned();
        let (dir_snap, mirror_stats) = api
            .store
            .mirror
            .with_directory_and_connection(
                &api.store,
                move |db, now| {
                    let db_bytes = mirror::storage::db_file_size(&dir_path);
                    directory::storage::snapshot(db, token, now, db_bytes)
                },
                |db, path, dir_snap| {
                    let stats = mirror::storage::inspect(db, path)?;
                    Ok((dir_snap, stats))
                },
            )
            .await?;

        let mut all_root_ids = BTreeSet::new();
        for id in dir_snap.hosts.keys() {
            all_root_ids.insert(id.clone());
        }
        for id in mirror_stats.roots.keys() {
            all_root_ids.insert(id.clone());
        }

        let mut total_sessions = 0u64;
        let mut archived_sessions = 0u64;
        let mut total_messages = 0u64;
        let mut total_content_bytes = 0u64;
        let mut orphan_host_count = 0u64;
        let mut orphan_sessions = 0u64;
        let mut orphan_content_bytes = 0u64;
        let mut hosts = Vec::with_capacity(all_root_ids.len());

        for root_id in all_root_ids {
            let dir_info = dir_snap.hosts.get(&root_id);
            let m_info = mirror_stats.roots.get(&root_id);

            let (display_name, status, mirror_paused) = match dir_info {
                Some(info) if info.revoked => (
                    info.display_name.clone(),
                    StorageHostStatus::Revoked,
                    info.mirror_paused,
                ),
                Some(info) if info.online => (
                    info.display_name.clone(),
                    StorageHostStatus::Online,
                    info.mirror_paused,
                ),
                Some(info) => (
                    info.display_name.clone(),
                    StorageHostStatus::Offline,
                    info.mirror_paused,
                ),
                None => (
                    root_id.chars().take(12).collect::<String>(),
                    StorageHostStatus::Orphan,
                    false,
                ),
            };

            let session_count = m_info.map_or(0, |m| m.session_count);
            let archived_count = m_info.map_or(0, |m| m.archived_session_count);
            let message_count = m_info.map_or(0, |m| m.message_count);
            let content_bytes = m_info.map_or(0, |m| m.content_bytes);
            let last_synced_at_ms = m_info.and_then(|m| m.last_synced_at_ms);

            if status == StorageHostStatus::Revoked && m_info.is_none() {
                continue;
            }

            let mirror_state = if mirror_paused {
                StorageHostMirrorState::Paused
            } else {
                match m_info {
                    Some(m) if !m.mirror_enabled => StorageHostMirrorState::HostDisabled,
                    Some(_) => StorageHostMirrorState::Active,
                    None => StorageHostMirrorState::Empty,
                }
            };

            total_sessions = total_sessions.saturating_add(session_count);
            archived_sessions = archived_sessions.saturating_add(archived_count);
            total_messages = total_messages.saturating_add(message_count);
            total_content_bytes = total_content_bytes.saturating_add(content_bytes);

            if matches!(
                status,
                StorageHostStatus::Revoked | StorageHostStatus::Orphan
            ) {
                orphan_host_count = orphan_host_count.saturating_add(1);
                orphan_sessions = orphan_sessions.saturating_add(session_count);
                orphan_content_bytes = orphan_content_bytes.saturating_add(content_bytes);
            }

            hosts.push(HostStorageSummary {
                root_id,
                display_name,
                status,
                mirror_state,
                mirror_paused,
                session_count,
                archived_session_count: archived_count,
                message_count,
                content_bytes,
                last_synced_at_ms,
            });
        }

        hosts.sort_by(|a, b| {
            b.content_bytes
                .cmp(&a.content_bytes)
                .then_with(|| b.session_count.cmp(&a.session_count))
                .then_with(|| a.display_name.cmp(&b.display_name))
        });

        let host_label = |root_id: &str| -> String {
            dir_snap
                .hosts
                .get(root_id)
                .map(|h| h.display_name.clone())
                .unwrap_or_else(|| root_id.chars().take(12).collect())
        };

        let largest_sessions = mirror_stats
            .largest_sessions
            .into_iter()
            .map(|s| {
                let host_display_name = host_label(&s.root_id);
                LargeSessionSummary {
                    root_id: s.root_id,
                    host_display_name,
                    session_id: s.session_id,
                    title: s.title,
                    kind: s.kind,
                    archived: s.archived,
                    active: s.active,
                    message_count: s.message_count,
                    content_bytes: s.content_bytes,
                    updated_at_ms: s.updated_at_ms,
                }
            })
            .collect();

        let excluded_sessions = dir_snap
            .excluded_sessions
            .into_iter()
            .map(|entry| {
                let host_display_name = host_label(&entry.root_id);
                ExcludedSessionEntry {
                    root_id: entry.root_id,
                    host_display_name,
                    session_id: entry.session_id,
                    title: entry.title,
                    excluded_at_ms: entry.excluded_at_ms,
                }
            })
            .collect();

        Ok(Json(StorageOverview {
            mirror_db_bytes: mirror_stats.mirror_db_bytes,
            mirror_active_bytes: mirror_stats.mirror_active_bytes,
            mirror_reclaimable_bytes: mirror_stats.mirror_reclaimable_bytes,
            directory_db_bytes: dir_snap.directory_db_bytes,
            total_sessions,
            archived_sessions,
            total_messages,
            total_content_bytes,
            orphan_host_count,
            orphan_sessions,
            orphan_content_bytes,
            policy: dir_snap.policy,
            hosts,
            largest_sessions,
            excluded_sessions,
        }))
    })
    .await
}

async fn preview_policy(
    State(api): State<Api>,
    headers: HeaderMap,
    TimedJson(request): TimedJson<StoragePolicyPreviewRequest>,
) -> ApiResult<Json<StoragePolicyPreview>> {
    let token = TokenHash::new(bearer(&headers)?);
    deadline(async move {
        let preview = api
            .store
            .mirror
            .with_directory_and_connection(
                &api.store,
                move |db, now| {
                    directory::storage::require_admin(db, token)?;
                    let (effective_days, effective_exclude) =
                        directory::storage::resolve_effective_policy_patch(
                            db,
                            request.preserve_retention,
                            request.retention_days,
                            request.exclude_archived,
                        )?;
                    Ok((effective_days, effective_exclude, now))
                },
                move |db, _, (effective_days, effective_exclude, now)| {
                    mirror::storage::preview_policy(db, effective_days, effective_exclude, now)
                },
            )
            .await?;
        Ok(Json(preview))
    })
    .await
}

async fn update_policy(
    State(api): State<Api>,
    headers: HeaderMap,
    TimedJson(request): TimedJson<StoragePolicyUpdateRequest>,
) -> ApiResult<Json<StorageActionResult>> {
    let token = TokenHash::new(bearer(&headers)?);
    compact_deadline(async move {
        let result = api
            .store
            .mirror
            .with_directory_outbox_and_connection(
                &api.store,
                move |db, now| {
                    let effective = directory::storage::set_global_policy(
                        db,
                        token,
                        request.preserve_retention,
                        request.retention_days,
                        request.exclude_archived,
                        now,
                    )?;
                    let op_id = directory::storage::enqueue_pending_op(
                        db,
                        directory::storage::PendingMirrorOpKind::PrunePolicy,
                        None,
                        None,
                        now,
                    )?;
                    Ok(((effective, now), vec![op_id]))
                },
                move |db, path, (effective, now), op_ids| {
                    let bytes_before = mirror::storage::db_file_size(path);
                    let (removed_sessions, removed_messages) = {
                        let tx = db.transaction()?;
                        for &op_id in op_ids {
                            let _ = mirror::storage::claim_pending_op(&tx, op_id)?;
                        }
                        let pruned = mirror::storage::prune_by_policy(
                            &tx,
                            effective.retention_days,
                            effective.exclude_archived,
                            now,
                        )?;
                        // Rotate all root cursors so live Hosts reconcile both tightened
                        // and relaxed policies cleanly on their next sync.
                        mirror::storage::rotate_all_cursors(&tx)?;
                        tx.commit()?;
                        pruned
                    };
                    let bytes_after = if request.compact && removed_sessions > 0 {
                        mirror::storage::best_effort_compact(db, path)
                    } else {
                        mirror::storage::db_file_size(path)
                    };
                    Ok(StorageActionResult {
                        removed_roots: 0,
                        removed_sessions,
                        removed_messages,
                        bytes_before,
                        bytes_after,
                        reclaimed_bytes: bytes_before.saturating_sub(bytes_after),
                    })
                },
            )
            .await?;
        Ok(Json(result))
    })
    .await
}

async fn pause_host(
    State(api): State<Api>,
    headers: HeaderMap,
    Path(root_id): Path<String>,
    TimedJson(request): TimedJson<HostMirrorPauseRequest>,
) -> ApiResult<Json<StorageActionResult>> {
    let token = TokenHash::new(bearer(&headers)?);
    let root_id: RegisteredRootId = root_id
        .parse()
        .map_err(|_| Error::Invalid("invalid root id"))?;
    compact_deadline(async move {
        let root_for_dir = root_id.clone();
        let result = api
            .store
            .mirror
            .with_directory_outbox_and_connection(
                &api.store,
                move |db, now| {
                    directory::storage::set_host_paused(
                        db,
                        token,
                        root_for_dir.as_str(),
                        request.paused,
                        now,
                    )?;
                    let op_ids = if !request.paused {
                        vec![directory::storage::enqueue_pending_op(
                            db,
                            directory::storage::PendingMirrorOpKind::RotateRootCursor,
                            Some(root_for_dir.as_str()),
                            None,
                            now,
                        )?]
                    } else if request.purge_existing {
                        vec![directory::storage::enqueue_pending_op(
                            db,
                            directory::storage::PendingMirrorOpKind::DeleteRoot,
                            Some(root_for_dir.as_str()),
                            None,
                            now,
                        )?]
                    } else {
                        Vec::new()
                    };
                    Ok(((), op_ids))
                },
                move |db, path, (), op_ids| {
                    let bytes_before = mirror::storage::db_file_size(path);
                    if !request.paused {
                        // Rotate cursor on resume so Hosts (including legacy ones whose
                        // pushes were ignored while paused) re-sync full inventory cleanly.
                        let tx = db.transaction()?;
                        for &op_id in op_ids {
                            let _ = mirror::storage::claim_pending_op(&tx, op_id)?;
                        }
                        mirror::storage::rotate_root_cursor(&tx, root_id.as_str())?;
                        tx.commit()?;
                        return Ok(StorageActionResult {
                            bytes_before,
                            bytes_after: bytes_before,
                            ..Default::default()
                        });
                    }
                    if !request.purge_existing {
                        return Ok(StorageActionResult {
                            bytes_before,
                            bytes_after: bytes_before,
                            ..Default::default()
                        });
                    }
                    let (removed_roots, removed_sessions, removed_messages) = {
                        let tx = db.transaction()?;
                        for &op_id in op_ids {
                            let _ = mirror::storage::claim_pending_op(&tx, op_id)?;
                        }
                        let purged = mirror::storage::purge_root(&tx, root_id.as_str())?;
                        tx.commit()?;
                        purged
                    };
                    let bytes_after =
                        if request.compact && (removed_roots > 0 || removed_sessions > 0) {
                            mirror::storage::best_effort_compact(db, path)
                        } else {
                            mirror::storage::db_file_size(path)
                        };
                    Ok(StorageActionResult {
                        removed_roots,
                        removed_sessions,
                        removed_messages,
                        bytes_before,
                        bytes_after,
                        reclaimed_bytes: bytes_before.saturating_sub(bytes_after),
                    })
                },
            )
            .await?;
        Ok(Json(result))
    })
    .await
}

async fn delete_host(
    State(api): State<Api>,
    headers: HeaderMap,
    Path(root_id): Path<String>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<StorageActionResult>> {
    let token = TokenHash::new(bearer(&headers)?);
    let root_id: RegisteredRootId = root_id
        .parse()
        .map_err(|_| Error::Invalid("invalid root id"))?;
    let compact = query
        .as_deref()
        .and_then(|raw| {
            url::form_urlencoded::parse(raw.as_bytes())
                .find(|(k, _)| k == "compact")
                .map(|(_, v)| v != "false" && v != "0")
        })
        .unwrap_or(true);
    compact_deadline(async move {
        let root_for_dir = root_id.clone();
        let result = api
            .store
            .mirror
            .with_directory_outbox_and_connection(
                &api.store,
                move |db, now| {
                    directory::storage::verify_host_deletable(db, token, root_for_dir.as_str())?;
                    let op_id = directory::storage::enqueue_pending_op(
                        db,
                        directory::storage::PendingMirrorOpKind::DeleteRoot,
                        Some(root_for_dir.as_str()),
                        None,
                        now,
                    )?;
                    Ok(((), vec![op_id]))
                },
                move |db, path, (), op_ids| {
                    let bytes_before = mirror::storage::db_file_size(path);
                    let (removed_roots, removed_sessions, removed_messages) = {
                        let tx = db.transaction()?;
                        for &op_id in op_ids {
                            let _ = mirror::storage::claim_pending_op(&tx, op_id)?;
                        }
                        let purged = mirror::storage::purge_root(&tx, root_id.as_str())?;
                        tx.commit()?;
                        purged
                    };
                    let bytes_after = if compact && (removed_roots > 0 || removed_sessions > 0) {
                        mirror::storage::best_effort_compact(db, path)
                    } else {
                        mirror::storage::db_file_size(path)
                    };
                    Ok(StorageActionResult {
                        removed_roots,
                        removed_sessions,
                        removed_messages,
                        bytes_before,
                        bytes_after,
                        reclaimed_bytes: bytes_before.saturating_sub(bytes_after),
                    })
                },
            )
            .await?;
        Ok(Json(result))
    })
    .await
}

async fn prune_orphans(
    State(api): State<Api>,
    headers: HeaderMap,
    TimedJson(request): TimedJson<PruneOrphansRequest>,
) -> ApiResult<Json<StorageActionResult>> {
    let token = TokenHash::new(bearer(&headers)?);
    compact_deadline(async move {
        let result = api
            .store
            .mirror
            .with_mirror_roots_outbox(
                &api.store,
                token,
                move |db, now, mirror_roots| {
                    let active_roots = directory::storage::active_root_ids(db, token)?;
                    directory::storage::clear_orphan_policies_and_exclusions(db)?;
                    let orphans: Vec<String> = mirror_roots
                        .into_iter()
                        .filter(|root| !active_roots.contains(root))
                        .collect();
                    let mut op_ids = Vec::with_capacity(orphans.len());
                    for root in &orphans {
                        op_ids.push(directory::storage::enqueue_pending_op(
                            db,
                            directory::storage::PendingMirrorOpKind::DeleteRoot,
                            Some(root.as_str()),
                            None,
                            now,
                        )?);
                    }
                    Ok((orphans, op_ids))
                },
                move |db, path, orphans, op_ids| {
                    let bytes_before = mirror::storage::db_file_size(path);
                    let (removed_roots, removed_sessions, removed_messages) = {
                        let tx = db.transaction()?;
                        for &op_id in op_ids {
                            let _ = mirror::storage::claim_pending_op(&tx, op_id)?;
                        }
                        let mut total_roots = 0u64;
                        let mut total_sessions = 0u64;
                        let mut total_messages = 0u64;
                        for root in &orphans {
                            let (r, s, m) = mirror::storage::purge_root(&tx, root)?;
                            total_roots += r;
                            total_sessions += s;
                            total_messages += m;
                        }
                        tx.commit()?;
                        (total_roots, total_sessions, total_messages)
                    };
                    let bytes_after =
                        if request.compact && (removed_roots > 0 || removed_sessions > 0) {
                            mirror::storage::best_effort_compact(db, path)
                        } else {
                            mirror::storage::db_file_size(path)
                        };
                    Ok(StorageActionResult {
                        removed_roots,
                        removed_sessions,
                        removed_messages,
                        bytes_before,
                        bytes_after,
                        reclaimed_bytes: bytes_before.saturating_sub(bytes_after),
                    })
                },
            )
            .await?;
        Ok(Json(result))
    })
    .await
}

async fn exclude_session(
    State(api): State<Api>,
    headers: HeaderMap,
    TimedJson(request): TimedJson<ExcludeSessionRequest>,
) -> ApiResult<Json<StorageActionResult>> {
    let token = TokenHash::new(bearer(&headers)?);
    if request.session_id.trim().is_empty() {
        return Err(Error::Invalid("session id must not be empty"));
    }
    compact_deadline(async move {
        let root_for_dir = request.root_id.clone();
        let session_for_dir = request.session_id.clone();
        let root_for_mirror = request.root_id.clone();
        let session_for_mirror = request.session_id.clone();
        let (result, captured_title) = api
            .store
            .mirror
            .with_directory_outbox_and_connection(
                &api.store,
                move |db, now| {
                    directory::storage::exclude_session(
                        db,
                        token,
                        root_for_dir.as_str(),
                        &session_for_dir,
                        "",
                        now,
                    )?;
                    let op_id = directory::storage::enqueue_pending_op(
                        db,
                        directory::storage::PendingMirrorOpKind::DeleteSession,
                        Some(root_for_dir.as_str()),
                        Some(&session_for_dir),
                        now,
                    )?;
                    Ok(((), vec![op_id]))
                },
                move |db, path, (), op_ids| {
                    let bytes_before = mirror::storage::db_file_size(path);
                    let (removed_sessions, removed_messages, title) = {
                        let tx = db.transaction()?;
                        for &op_id in op_ids {
                            let _ = mirror::storage::claim_pending_op(&tx, op_id)?;
                        }
                        let deleted = mirror::storage::delete_session(
                            &tx,
                            root_for_mirror.as_str(),
                            &session_for_mirror,
                        )?;
                        tx.commit()?;
                        deleted
                    };
                    let bytes_after = if request.compact && removed_sessions > 0 {
                        mirror::storage::best_effort_compact(db, path)
                    } else {
                        mirror::storage::db_file_size(path)
                    };
                    Ok((
                        StorageActionResult {
                            removed_roots: 0,
                            removed_sessions,
                            removed_messages,
                            bytes_before,
                            bytes_after,
                            reclaimed_bytes: bytes_before.saturating_sub(bytes_after),
                        },
                        title,
                    ))
                },
            )
            .await?;
        // Conditional UPDATE-only backfill so a concurrent restore_session can never be resurrected.
        if let Some(title) = captured_title
            && !title.is_empty()
        {
            let root_for_title = request.root_id;
            let session_for_title = request.session_id;
            if let Err(error) = api
                .store
                .transaction(move |db, _| {
                    directory::storage::backfill_excluded_title(
                        db,
                        root_for_title.as_str(),
                        &session_for_title,
                        &title,
                    )
                })
                .await
            {
                tracing::warn!(%error, "could not backfill excluded session title");
            }
        }
        Ok(Json(result))
    })
    .await
}

async fn restore_session(
    State(api): State<Api>,
    headers: HeaderMap,
    TimedJson(request): TimedJson<RestoreSessionRequest>,
) -> ApiResult<Json<RestoreSessionResponse>> {
    let token = TokenHash::new(bearer(&headers)?);
    deadline(async move {
        let root_for_dir = request.root_id.clone();
        let session_for_dir = request.session_id.clone();
        let root_for_mirror = request.root_id;
        let restored = api
            .store
            .mirror
            .with_directory_outbox_and_connection(
                &api.store,
                move |db, now| {
                    let restored = directory::storage::restore_session(
                        db,
                        token,
                        root_for_dir.as_str(),
                        &session_for_dir,
                    )?;
                    let op_ids = if restored {
                        vec![directory::storage::enqueue_pending_op(
                            db,
                            directory::storage::PendingMirrorOpKind::RotateRootCursor,
                            Some(root_for_dir.as_str()),
                            None,
                            now,
                        )?]
                    } else {
                        Vec::new()
                    };
                    Ok((restored, op_ids))
                },
                move |db, _, restored, op_ids| {
                    if restored {
                        // Rotate synced_cursor so online Hosts immediately reconcile inventory
                        // and re-upload the restored conversation even after a fast exclude->restore.
                        let tx = db.transaction()?;
                        for &op_id in op_ids {
                            let _ = mirror::storage::claim_pending_op(&tx, op_id)?;
                        }
                        mirror::storage::rotate_root_cursor(&tx, root_for_mirror.as_str())?;
                        tx.commit()?;
                    }
                    Ok(restored)
                },
            )
            .await?;
        Ok(Json(RestoreSessionResponse { restored }))
    })
    .await
}

async fn compact(
    State(api): State<Api>,
    headers: HeaderMap,
) -> ApiResult<Json<StorageActionResult>> {
    let token = TokenHash::new(bearer(&headers)?);
    compact_deadline(async move {
        let (bytes_before, bytes_after) = api
            .store
            .mirror
            .with_directory_and_connection(
                &api.store,
                move |db, _| directory::storage::require_admin(db, token),
                |db, path, ()| mirror::storage::compact(db, path),
            )
            .await?;
        Ok(Json(StorageActionResult {
            removed_roots: 0,
            removed_sessions: 0,
            removed_messages: 0,
            bytes_before,
            bytes_after,
            reclaimed_bytes: bytes_before.saturating_sub(bytes_after),
        }))
    })
    .await
}
