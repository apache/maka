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
use maka_agent_facts::room::RoomParticipantActivity;
use maka_agent_state::session_catalog::{
    ActivityFilter, Filter, Position, Record, SessionMetadata, SideQuestions,
};

pub(super) async fn catalog_scope(owner: &Owner, input: &List) -> Result<CatalogScope, String> {
    let selection = match &input.scope {
        SessionListScope::All | SessionListScope::Grouped => CatalogSelection::All,
        SessionListScope::SideQuestions { session_id } => {
            owner.require_session(session_id).await?;
            CatalogSelection::All
        }
        SessionListScope::Children { session_id } => {
            owner.require_session(session_id).await?;
            CatalogSelection::Children(session_id.clone())
        }
        SessionListScope::Project { project_id } => CatalogSelection::Project(*project_id),
        SessionListScope::Workspace { session_id } => CatalogSelection::Workspace {
            session_id: session_id.clone(),
            path: owner
                .session(session_id)
                .await?
                .configuration
                .workspace
                .path,
        },
    };
    Ok(CatalogScope::Owned {
        id_prefix: owner.prefix.clone(),
        selection,
        title_query: input.title_query.clone(),
    })
}

pub(super) fn catalog_filter(input: &List, exclude_incognito: bool) -> Filter {
    Filter {
        base: maka_event_log::sessions::CatalogFilter {
            roots_only: input.roots_only,
            archived_only: matches!(input.filter, SessionFilter::Archived),
            include_archived: input.include_archived
                || matches!(input.filter, SessionFilter::Archived),
        },
        activity: match input.filter {
            SessionFilter::All | SessionFilter::Archived => ActivityFilter::All,
            SessionFilter::NeedsYou => ActivityFilter::NeedsYou,
            SessionFilter::Active => ActivityFilter::Active,
            SessionFilter::ActiveOrUnread => ActivityFilter::ActiveOrUnread,
        },
        room: input.kind.map(|kind| kind == SessionKind::Room),
        side: match &input.scope {
            SessionListScope::SideQuestions { session_id } => SideQuestions::Of(session_id.clone()),
            _ => SideQuestions::Hidden,
        },
        exclude_incognito,
        grouped_only: matches!(input.scope, SessionListScope::Grouped),
        exclude_scheduled: input.exclude_scheduled,
    }
}

pub(super) async fn catalog_structure_revision(
    owner: &Owner,
    input: &List,
) -> Result<String, String> {
    owner
        .canonical_catalog()?
        .structure_revision(
            catalog_scope(owner, input).await?,
            catalog_filter(input, false),
        )
        .await
        .map_err(catalog_error)
}

pub(super) async fn catalog_page(
    owner: &Owner,
    input: &List,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<SessionPage, String> {
    catalog_page_filtered(owner, input, false, stop).await
}

pub(super) async fn catalog_page_filtered(
    owner: &Owner,
    input: &List,
    exclude_incognito: bool,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<SessionPage, String> {
    let (revision, position) = match &input.position {
        crate::contract::SessionPosition::Start => (None, Position::Start),
        crate::contract::SessionPosition::At { cursor } => (None, Position::At(cursor.clone())),
        crate::contract::SessionPosition::After { revision, cursor } => {
            (revision.clone(), Position::After(cursor.clone()))
        }
        crate::contract::SessionPosition::Before { revision, cursor } => {
            (revision.clone(), Position::Before(cursor.clone()))
        }
    };
    if matches!(&position, Position::At(cursor) | Position::After(cursor) | Position::Before(cursor) if !owner.owns(cursor))
    {
        return Err("agent_cursor_invalid".into());
    }
    let reverse = matches!(position, Position::Before(_));
    let page = owner
        .canonical_catalog()?
        .with_cancellation(stop.clone())
        .page(
            catalog_scope(owner, input).await?,
            revision,
            position,
            catalog_filter(input, exclude_incognito),
            32,
        )
        .await
        .map_err(catalog_error)?;
    let sessions = page
        .sessions
        .into_iter()
        .map(|record| summary(owner, record))
        .collect::<Result<Vec<_>, _>>()?;
    let mut result = SessionPage {
        revision: page.revision,
        sessions,
        needs_you_count: page.pending_session_count,
        total_count: page.total_count,
        before: page.previous_cursor,
        after: page.next_cursor,
    };
    while !maka_workspace_support::fits(&result) && result.sessions.len() > 1 {
        if reverse {
            result.sessions.remove(0);
            result.before = result.sessions.first().map(|session| session.id.clone());
        } else {
            result.sessions.pop();
            result.after = result.sessions.last().map(|session| session.id.clone());
        }
    }
    Ok(result)
}

fn catalog_error(error: maka_event_log::StoreError) -> String {
    match error {
        maka_event_log::StoreError::RevisionConflict { .. } => "agent_catalog_changed".into(),
        error => format!("agent_catalog_unavailable: {error}"),
    }
}

fn metadata_item(row: SessionMetadata) -> SessionMetadataItem {
    SessionMetadataItem {
        id: row.id,
        kind: if row.is_room {
            SessionKind::Room
        } else {
            SessionKind::Agent
        },
        title: row.title,
        workspace_path: row.workspace_path,
        parent_session_id: row.parent_session_id,
        ancestor_ids: row.ancestor_ids,
        archived: row.archived,
    }
}

pub(super) async fn session_metadata(
    owner: &Owner,
    input: &SessionMetadataRead,
) -> Result<SessionMetadataPage, String> {
    if input.session_ids.len() > 128 {
        return Err("agent_session_metadata_limit".into());
    }
    let mut ids = Vec::with_capacity(input.session_ids.len());
    let mut seen = std::collections::HashSet::with_capacity(input.session_ids.len());
    for id in &input.session_ids {
        if owner.owns(id) && seen.insert(id.as_str()) {
            ids.push(id.clone());
        }
    }
    if ids.is_empty() {
        return Ok(SessionMetadataPage {
            sessions: Vec::new(),
        });
    }
    let rows = owner
        .canonical_catalog()?
        .metadata_batch(ids)
        .await
        .map_err(catalog_error)?;
    Ok(SessionMetadataPage {
        sessions: rows.into_iter().map(metadata_item).collect(),
    })
}

pub(super) async fn watch_session_metadata(
    owner: &Owner,
    input: &SessionMetadataRead,
    context: &Context,
) -> Result<(), String> {
    if input.session_ids.len() > 128 {
        return Err("agent_session_metadata_limit".into());
    }
    let mut ids = Vec::with_capacity(input.session_ids.len());
    let mut seen = std::collections::HashSet::with_capacity(input.session_ids.len());
    for id in &input.session_ids {
        if owner.owns(id) && seen.insert(id.as_str()) {
            ids.push(id.clone());
        }
    }
    if ids.is_empty() {
        context
            .emit(encode(SessionMetadataPage {
                sessions: Vec::new(),
            })?)
            .await?;
        context.scope().cancellation.cancelled().await;
        return Err("agent_observation_cancelled".into());
    }
    let mut subscriptions = Vec::with_capacity(ids.len());
    for id in &ids {
        subscriptions.push(
            owner
                .store
                .subscribe_session(id)
                .map_err(|error| error.to_string())?,
        );
    }
    let mut last: Option<SessionMetadataPage> = None;
    loop {
        for sub in &mut subscriptions {
            sub.borrow_and_update();
        }
        let rows = owner
            .canonical_catalog()?
            .metadata_batch(ids.clone())
            .await
            .map_err(catalog_error)?;
        let page = SessionMetadataPage {
            sessions: rows.into_iter().map(metadata_item).collect(),
        };
        if last.as_ref() != Some(&page) {
            last = Some(page.clone());
            context.emit(encode(page)?).await?;
        }
        let wait_any = async {
            let futs = subscriptions.iter_mut().map(|sub| Box::pin(sub.changed()));
            let (res, _, _): (Result<(), maka_event_log::StoreError>, _, _) =
                futures_util::future::select_all(futs).await;
            res
        };
        tokio::select! {
            biased;
            _ = context.scope().cancellation.cancelled() => {
                return Err("agent_observation_cancelled".into());
            }
            res = wait_any => {
                res.map_err(|_| "agent_observation_closed".to_owned())?;
            }
        }
    }
}

pub(crate) fn summary(owner: &Owner, record: Record) -> Result<Session, String> {
    summary_for(&owner.data_source, record)
}

pub(crate) fn summary_for(data_source: &DataSource, record: Record) -> Result<Session, String> {
    let SessionRecord {
        id,
        revision,
        created_at,
        updated_at,
        archived,
        configuration,
        workspace_binding,
        configuration_digest,
    } = record.metadata;
    let session = resolve_session(SessionRecord {
        id,
        revision,
        created_at,
        updated_at,
        archived,
        workspace_binding,
        configuration_digest,
        configuration: serde_json::from_value::<StoredSessionConfiguration>(configuration)
            .map_err(|error| format!("agent_session_configuration_invalid: {error}"))?,
    })?;
    let (home_room, home_room_title, home_room_session_id) =
        match session.configuration.home_room.zip(record.home_room) {
            Some((reference, room)) => (Some(reference), Some(room.title), Some(room.session_id)),
            None => (None, None, None),
        };
    let activity = if record.status.pending_interaction_since.is_some()
        || ((record.is_room || home_room.is_some())
            && record.room_activity == RoomParticipantActivity::Waiting)
    {
        SessionActivity::Waiting
    } else if record.status.working || record.room_activity == RoomParticipantActivity::Working {
        SessionActivity::Working
    } else {
        SessionActivity::Idle
    };
    let branch = record
        .lineage
        .as_ref()
        .and_then(|lineage| lineage.branch())
        .map(|origin| SessionBranch {
            session_id: origin.parent_session_id.clone(),
            position: origin.position.clone(),
            side: origin.side,
        });
    Ok(Session {
        kind: if record.is_room {
            SessionKind::Room
        } else {
            SessionKind::Agent
        },
        incognito: session.configuration.incognito,
        home_room,
        home_room_title,
        home_room_session_id,
        parent_session_id: session.configuration.parent_session_id,
        baka_chat: record.baka_chat,
        ancestor_ids: record.ancestor_ids,
        parent_title: record.parent_title,
        branch,
        backend: session.configuration.backend,
        applied_role: session.configuration.applied_role,
        tools: session.configuration.tools,
        has_system_prompt: session.configuration.system_prompt.is_some(),
        data_source: Box::new(data_source.clone()),
        permissions: session.configuration.permissions,
        host_capabilities: session.configuration.host_capabilities,
        host_capability_ceiling: session.configuration.host_capability_ceiling,
        boundary_revision: session.configuration.boundary_revision,
        binding: session.configuration.binding,
        activity,
        id: session.id,
        revision: session.revision,
        title: session.configuration.title,
        labels: session.configuration.labels,
        workspace: session.configuration.workspace,
        created_at: session.created_at,
        updated_at: session.updated_at,
        archived: session.archived,
        pinned: session.configuration.pinned,
        group_id: record.group_id,
        has_unread: record.read_state.has_unread,
        unread_count: record.read_state.unread_count,
        muted: record.muted,
        last_read_message_id: record.read_state.last_read_message_id,
        has_active_children: record.has_active_children,
        room_agents: record.room_agents,
        tail_message_id: record.last_message.map(|message| message.tail_message_id),
        last_run_terminal: (activity == SessionActivity::Idle)
            .then(|| {
                record
                    .status
                    .latest
                    .as_ref()
                    .and_then(|run| run.terminal.clone())
            })
            .flatten(),
    })
}

pub(super) const CATALOG_REFRESH_MIN_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(150);

pub(super) async fn wait_for_catalog_refresh(
    changes: &mut tokio::sync::watch::Receiver<()>,
    physical: &mut tokio::sync::watch::Receiver<()>,
    physical_changed: &mut bool,
    cancellation: &tokio_util::sync::CancellationToken,
    throttle_until: Option<tokio::time::Instant>,
) -> Result<(), String> {
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => return Err("agent_observation_cancelled".into()),
        result = changes.changed() => result.map_err(|_| "agent_observation_closed")?,
        result = physical.changed() => {
            result.map_err(|_| "agent_observation_closed")?;
            *physical_changed = true;
        }
    }
    if let Some(deadline) = throttle_until {
        let now = tokio::time::Instant::now();
        if deadline > now {
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err("agent_observation_cancelled".into()),
                _ = tokio::time::sleep_until(deadline) => {}
            }
            if changes.has_changed().is_err() || physical.has_changed().is_err() {
                return Err("agent_observation_closed".into());
            }
        }
    }
    Ok(())
}
