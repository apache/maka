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
use crate::session_history::{
    SessionHistory,
    snapshot::{IndexedRead, IndexedReadError, Snapshot, catalog as snapshot_catalog},
};
use maka_agent_facts::artifact::content_digest;
use maka_event_log::{sessions::CatalogSelection, workspace_bindings::WorkspaceBinding};
use maka_sandbox::workspace::BindingRef;
use rusqlite::{OptionalExtension, params_from_iter, types::Value as SqlValue};
use serde_json::Value;
use std::sync::LazyLock;

const HOME_ROOM: &str = "CASE WHEN s.catalog_unpinned=1 THEN CASE json_extract(s.configuration,'$.homeRoom.kind')
 WHEN 'local' THEN (
    SELECT json_array(COALESCE(json_extract(h.configuration,'$.title'),''),h.id,NULL)
    FROM agent_room_members m
    JOIN session_control h ON h.id=m.session AND h.archived=0
    JOIN session_creations hr ON hr.session_id=h.id AND hr.ready=1 AND hr.visible=1
    WHERE m.owner=?1 AND m.session=json_extract(s.configuration,'$.homeRoom.roomSessionId')
      AND m.member_session=s.id
      AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=h.id AND d.remove_session=1))
 WHEN 'joined' THEN (
    SELECT json_array(j.room_title,j.room_id,j.home_root_id)
    FROM agent_joined_remote_rooms j JOIN agent_joined_room_actors a ON a.join_id=j.join_id
    WHERE j.membership_id=json_extract(s.configuration,'$.homeRoom.membershipId')
      AND j.state='active' AND a.local_session_id=s.id)
 END END";

impl rusqlite::types::FromSql for HomeRoom {
    fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        let (title, room, root): (String, String, Option<String>) =
            serde_json::from_str(value.as_str()?)
                .map_err(|error| rusqlite::types::FromSqlError::Other(Box::new(error)))?;
        Ok(Self {
            session_id: match root {
                Some(root) => crate::room::guest::room_uri(&root, &room),
                None => room,
            },
            title,
        })
    }
}

const NEEDS_YOU_CANDIDATES: &str = "FROM (
 SELECT session FROM agent_interaction_pending WHERE session>=?2 AND session<?3
 UNION
 SELECT id FROM session_control INDEXED BY agent_session_home_room
 WHERE id>=?2 AND id<?3 AND json_extract(configuration,'$.homeRoom') IS NOT NULL
) ps CROSS JOIN session_control s ON s.id=ps.session";

const PENDING: &str = "EXISTS(SELECT 1 FROM agent_interaction_pending p
 CROSS JOIN agent_interaction_requests q ON q.request=p.request
 CROSS JOIN agent_catalog_runs w ON w.run=q.run
 WHERE p.session=s.id AND w.owner=?1 AND w.live=1 AND w.admission_sequence>COALESCE(source.sequence,0))";

const ROOM_ISSUE: &str = "(EXISTS(SELECT 1 FROM agent_catalog_runs w
 WHERE w.owner=?1 AND w.session=s.id AND w.live=1 AND w.blocked=1
 AND w.admission_sequence>COALESCE(source.sequence,0))
 OR (SELECT f.terminal='\"failed\"' AND f.terminal_sequence>COALESCE((
 SELECT k.read_through FROM agent_catalog_controls k WHERE k.owner=?1 AND k.session=s.id),0)
 FROM agent_catalog_runs f WHERE f.owner=?1 AND f.session=s.id
 AND f.admission_sequence>COALESCE(source.sequence,0) ORDER BY f.admission_sequence DESC LIMIT 1))";

const ROOM_AGENTS: &str = "CASE WHEN room.session IS NOT NULL THEN
 (SELECT COUNT(*) FROM agent_room_members m JOIN session_control ms ON ms.id=m.member_session AND ms.archived=0
  WHERE m.owner=?1 AND m.session=room.session
    AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=ms.id AND d.remove_session=1))
 +(SELECT COUNT(*) FROM agent_room_remote_members m WHERE m.owner=?1 AND m.session=room.session)
 +(SELECT COUNT(*) FROM agent_room_memberships m JOIN agent_room_actors a ON a.membership_id=m.membership_id
  WHERE m.owner=?1 AND m.room=room.session AND m.status='active' AND m.mode='collaborate')
 END";

static NEEDS_YOU: LazyLock<String> =
    LazyLock::new(|| format!("({PENDING} OR ({ROOM_ISSUE} AND ({HOME_ROOM}) IS NOT NULL))"));

pub(crate) fn member_activity_sql(members: &str, session: &str, scope: &str) -> String {
    format!(
        "COALESCE((SELECT MAX(CASE
           WHEN {PENDING} OR {ROOM_ISSUE} THEN 2
           WHEN EXISTS(SELECT 1 FROM agent_catalog_runs w WHERE w.owner=?1 AND w.session=s.id
             AND w.live=1 AND w.admission_sequence>COALESCE(source.sequence,0)) THEN 1 ELSE 0 END)
         FROM {members} m CROSS JOIN session_control s ON s.id={session}
         JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1
         LEFT JOIN agent_namespaces ns ON ns.owner=?1 AND ns.session=s.id
         LEFT JOIN agent_session_history source ON source.sequence=(
           SELECT MAX(marker.sequence) FROM agent_session_history marker INDEXED BY agent_session_history_historical
           WHERE marker.namespace_id=ns.id AND marker.historical=1)
         WHERE {scope} AND s.archived=0
           AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1)),0)"
    )
}

pub(crate) fn read_member_activity(
    row: &rusqlite::Row<'_>,
    index: usize,
) -> rusqlite::Result<RoomParticipantActivity> {
    match row.get(index)? {
        0 => Ok(RoomParticipantActivity::Idle),
        1 => Ok(RoomParticipantActivity::Working),
        2 => Ok(RoomParticipantActivity::Waiting),
        n => Err(rusqlite::Error::IntegralValueOutOfRange(index, n)),
    }
}

fn baka_chat(prefix: usize) -> String {
    format!(
        "EXISTS (
        SELECT 1 FROM plugin_data
        WHERE package_id='maka.baka' AND scope_id='profile'
          AND key=?{prefix}||'watch/'||s.id
          AND (value_json ->> 'mode'='direct' OR value_json ->> 'adopted'=1)
    ) OR EXISTS (
        SELECT 1 FROM plugin_data
        WHERE package_id='maka.baka' AND scope_id='profile'
          AND key=?{prefix}||'chat/'||s.id AND value_json IS NOT NULL
    )"
    )
}

// Hydrate exact session IDs (already filtered and ordered by Selection::keys or
// direct lookup) via json_each(?4) -> session_control PK, preserving input order.
static RECORDS_SQL: LazyLock<String> = LazyLock::new(|| {
    let chat = baka_chat(2);
    let activity = member_activity_sql(
        "agent_room_members",
        "m.member_session",
        "m.owner=?1 AND m.session=room.session",
    );
    format!("WITH RECURSIVE active_parents AS MATERIALIZED (
 SELECT json_extract(cs.configuration,'$.parentSessionId') AS parent_id
 FROM agent_catalog_runs w INDEXED BY agent_catalog_runs_live_only
 JOIN session_control cs ON cs.id=w.session
 JOIN session_creations cr ON cr.session_id=cs.id AND cr.ready=1 AND cr.visible=1
 WHERE w.owner=?1 AND w.live=1
   AND cs.id>=?2 AND cs.id<?3 AND substr(cs.id,1,length(?2))=?2
   AND cs.archived=0
   AND json_extract(cs.configuration,'$.parentSessionId') IS NOT NULL
   AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=cs.id AND d.remove_session=1)
   AND NOT EXISTS(SELECT 1 FROM agent_interaction_pending p JOIN agent_interaction_requests q ON q.request=p.request WHERE p.session=cs.id AND q.run=w.run)
 UNION
 SELECT json_extract(p.configuration,'$.parentSessionId')
 FROM active_parents a
 JOIN session_control p ON p.id=a.parent_id
 JOIN session_creations pr ON pr.session_id=p.id AND pr.ready=1 AND pr.visible=1
 WHERE p.archived=0
   AND p.id>=?2 AND p.id<?3 AND substr(p.id,1,length(?2))=?2
   AND json_extract(p.configuration,'$.parentSessionId') IS NOT NULL
   AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=p.id AND d.remove_session=1)
)
SELECT s.id,s.revision,s.created_at,
 max(s.updated_at,COALESCE((SELECT at FROM agent_catalog_messages m WHERE m.owner=?1 AND m.session=s.id AND m.sequence>COALESCE(source.sequence,0) ORDER BY m.at DESC,m.sequence DESC LIMIT 1),0),COALESCE(CASE WHEN room.session IS NOT NULL THEN (SELECT at FROM agent_room_messages m WHERE m.owner=?1 AND m.session=s.id ORDER BY m.at DESC,m.sequence DESC LIMIT 1) END,0)),
 s.archived,s.configuration,
 b.id,b.workspace_json,b.permission_epoch,b.metadata_epoch,
 COALESCE(k.revision,0),k.read_message,k.lineage,
 CASE WHEN room.session IS NOT NULL THEN COALESCE(a.unread_count,0)>0
 WHEN source.run IS NULL THEN COALESCE(a.terminal_sequence,0)>COALESCE(k.read_through,0)
 ELSE EXISTS(SELECT 1 FROM agent_catalog_runs unread_run WHERE unread_run.owner=?1 AND unread_run.session=s.id AND unread_run.admission_sequence>source.sequence AND unread_run.terminal_sequence>max(COALESCE(k.read_through,0),source.sequence)) END,
 COALESCE(CASE WHEN room.session IS NOT NULL THEN (SELECT message FROM agent_room_messages m WHERE m.owner=?1 AND m.session=s.id ORDER BY sequence DESC LIMIT 1) END,(SELECT message FROM agent_catalog_messages m WHERE m.owner=?1 AND m.session=s.id AND m.sequence>COALESCE(source.sequence,0) ORDER BY sequence DESC LIMIT 1)),
 COALESCE(CASE WHEN room.session IS NOT NULL THEN (SELECT at FROM agent_room_messages m WHERE m.owner=?1 AND m.session=s.id ORDER BY sequence DESC LIMIT 1) END,(SELECT at FROM agent_catalog_messages m WHERE m.owner=?1 AND m.session=s.id AND m.sequence>COALESCE(source.sequence,0) ORDER BY sequence DESC LIMIT 1)),
 COALESCE(CASE WHEN room.session IS NOT NULL THEN (SELECT substr(COALESCE(json_extract(body_json,'$.content.display_text'),json_extract(body_json,'$.content.text')),1,160) FROM agent_room_messages m WHERE m.owner=?1 AND m.session=s.id ORDER BY sequence DESC LIMIT 1) END,(SELECT preview FROM agent_catalog_messages m WHERE m.owner=?1 AND m.session=s.id AND m.sequence>COALESCE(source.sequence,0) ORDER BY sequence DESC LIMIT 1)),
 (SELECT MIN(p.created_at) FROM agent_interaction_pending p JOIN agent_interaction_requests q ON q.request=p.request
  JOIN agent_run_specs spec ON spec.run=q.run JOIN agent_catalog_runs pending_run ON pending_run.run=q.run WHERE p.session=s.id AND spec.owner=?1 AND pending_run.live=1 AND pending_run.admission_sequence>COALESCE(source.sequence,0)),
 r.run,r.terminal,r.stopped,r.blocked,r.unknown_effects,r.cleanup_pending,r.late_sequence,
 EXISTS(SELECT 1 FROM agent_catalog_runs w WHERE w.owner=?1 AND w.session=s.id AND w.admission_sequence>COALESCE(source.sequence,0) AND w.live=1),
 EXISTS(SELECT 1 FROM agent_catalog_runs w WHERE w.owner=?1 AND w.session=s.id AND w.admission_sequence>COALESCE(source.sequence,0) AND w.live=1 AND w.blocked=1),
 EXISTS(SELECT 1 FROM agent_catalog_runs w WHERE w.owner=?1 AND w.session=s.id AND w.admission_sequence>COALESCE(source.sequence,0) AND w.unknown_effects=1),
 EXISTS(SELECT 1 FROM agent_catalog_runs w WHERE w.owner=?1 AND w.session=s.id AND w.admission_sequence>COALESCE(source.sequence,0) AND w.cleanup_pending=1),
 EXISTS(SELECT 1 FROM agent_catalog_runs w WHERE w.owner=?1 AND w.session=s.id AND w.admission_sequence>COALESCE(source.sequence,0) AND w.late_sequence>COALESCE(k.read_through,0)),
 latest_spec.schema_version,
 (SELECT e.schema_version FROM agent_catalog_events e WHERE e.owner=?1 AND e.session=s.id ORDER BY revision DESC LIMIT 1),
 source.run,COALESCE(source.sequence,0)>COALESCE(k.read_through,0),
 room.revision,
 EXISTS(SELECT 1 FROM active_parents ap WHERE ap.parent_id=s.id),
 (SELECT gm.group_id FROM agent_session_group_members gm WHERE gm.owner=?1 AND gm.session=s.id),
 {HOME_ROOM},
 CASE WHEN room.session IS NOT NULL THEN {activity}
      WHEN json_extract(s.configuration,'$.homeRoom') IS NOT NULL AND {ROOM_ISSUE} THEN 2
      ELSE 0 END,
 CASE WHEN room.session IS NOT NULL THEN COALESCE(a.unread_count,0)
 ELSE 0 END,
 CASE WHEN room.session IS NOT NULL THEN room.muted ELSE 0 END,
 {ROOM_AGENTS},
 CASE WHEN json_extract(s.configuration,'$.parentSessionId') IS NOT NULL AND ({chat}) THEN 1 END
FROM json_each(?4) AS wanted
CROSS JOIN session_control s ON s.id=wanted.value
JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1
LEFT JOIN workspace_bindings b ON b.id=json_extract(s.configuration,'$.workspace.id')
LEFT JOIN agent_catalog_controls k ON k.owner=?1 AND k.session=s.id
LEFT JOIN agent_rooms room ON room.owner=?1 AND room.session=s.id
LEFT JOIN agent_namespaces ns ON ns.owner=?1 AND ns.session=s.id
LEFT JOIN agent_session_history source ON source.sequence=(SELECT marker.sequence FROM agent_session_history marker INDEXED BY agent_session_history_historical WHERE marker.namespace_id=ns.id AND marker.historical=1 ORDER BY marker.sequence DESC LIMIT 1)
LEFT JOIN agent_catalog_sessions a ON a.owner=?1 AND a.session=s.id
LEFT JOIN agent_catalog_runs r ON r.run=(SELECT run FROM agent_catalog_runs l WHERE l.owner=?1 AND l.session=s.id AND l.admission_sequence>COALESCE(source.sequence,0) ORDER BY admission_sequence DESC LIMIT 1)
LEFT JOIN agent_run_specs latest_spec ON latest_spec.run=r.run
WHERE s.id>=?2 AND s.id<?3 AND substr(s.id,1,length(?2))=?2
  AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1)
ORDER BY wanted.key")
});

#[derive(Clone)]
struct Key {
    unpinned: bool,
    recency: i64,
    id: String,
}
struct KeysSpec {
    owner_key: String,
    id_prefix: String,
    id_prefix_upper: String,
    session: Option<String>,
    cwd: Option<String>,
    prefix: Option<String>,
    project: Option<String>,
    title: String,
    parent: Option<String>,
    archive_mode: u8,
    roots_only: bool,
    activity: ActivityFilter,
    room: Option<bool>,
    side: SideQuestions,
    exclude_incognito: bool,
    grouped_only: bool,
    exclude_scheduled: bool,
}
struct SqlParams(Vec<SqlValue>);
impl SqlParams {
    fn new() -> Self {
        Self(Vec::with_capacity(12))
    }
    fn push(&mut self, value: impl Into<SqlValue>) -> usize {
        self.0.push(value.into());
        self.0.len()
    }
}
#[derive(Clone, Copy)]
struct ScopeParamRefs {
    owner_p: usize,
    prefix_lo_p: usize,
    prefix_hi_p: usize,
}

#[derive(Default)]
struct ScopeJoinState {
    joined_bindings: bool,
    joined_groups: bool,
    joined_controls: bool,
    joined_room: bool,
    applied_session: bool,
    applied_parent: bool,
    applied_cwd: bool,
    applied_project: bool,
}
struct Selection {
    spec: KeysSpec,
    catalog: SessionCatalog,
}
impl Selection {
    fn new(
        catalog: &SessionCatalog,
        scope: &CatalogScope,
        filter: &Filter,
    ) -> Result<Self, StoreError> {
        let mut session = None;
        let mut cwd = None;
        let mut prefix = None;
        let mut project = None;
        let mut title = String::new();
        let mut parent = None;
        match scope {
            CatalogScope::Profile => {}
            CatalogScope::Session(id) => {
                catalog.check_session(id)?;
                session = Some(id.clone());
            }
            CatalogScope::Workspace(path) => cwd = Some(path.clone()),
            CatalogScope::IdPrefix(p) => prefix = Some(p.clone()),
            CatalogScope::Owned {
                id_prefix,
                selection,
                title_query,
            } => {
                prefix = Some(id_prefix.clone());
                title = title_query.clone();
                match selection {
                    CatalogSelection::All => {}
                    CatalogSelection::Children(id) => {
                        catalog.check_session(id)?;
                        parent = Some(id.clone());
                    }
                    CatalogSelection::Project(id) => project = Some(id.to_string()),
                    CatalogSelection::Workspace { session_id, path } => {
                        catalog.check_session(session_id)?;
                        cwd = Some(path.clone());
                    }
                }
            }
        }
        if let Some(prefix) = &prefix {
            maka_agent_facts::interaction::entity_id(prefix).map_err(invalid)?;
            if !prefix.starts_with(&catalog.id_prefix) {
                return Err(invalid("catalog scope broadens the native owner namespace"));
            }
        }
        if let SideQuestions::Of(parent) = &filter.side {
            catalog.check_session(parent)?;
        }
        let owner_key = catalog.owner_key()?;
        let id_prefix = catalog.id_prefix.clone();
        let id_prefix_upper = format!("{id_prefix}~");
        let archive_mode = if filter.base.archived_only {
            2u8
        } else {
            u8::from(!filter.base.include_archived)
        };
        Ok(Self {
            catalog: catalog.clone(),
            spec: KeysSpec {
                owner_key,
                id_prefix,
                id_prefix_upper,
                session,
                cwd,
                prefix,
                project,
                title,
                parent,
                archive_mode,
                roots_only: filter.base.roots_only,
                activity: filter.activity,
                room: filter.room,
                side: filter.side.clone(),
                exclude_incognito: filter.exclude_incognito,
                grouped_only: filter.grouped_only,
                exclude_scheduled: filter.exclude_scheduled,
            },
        })
    }
    fn append_scope_predicates(
        &self,
        p: &mut SqlParams,
        scope: ScopeParamRefs,
        from_clause: &mut String,
        where_clauses: &mut Vec<String>,
        state: &mut ScopeJoinState,
        include_roots_only: bool,
    ) {
        let ScopeParamRefs {
            owner_p,
            prefix_lo_p,
            prefix_hi_p,
        } = scope;
        let s = &self.spec;
        if !state.applied_session
            && let Some(scope_id) = &s.session
        {
            let scope_p = p.push(scope_id.clone());
            where_clauses.push(format!("s.id=?{scope_p}"));
            state.applied_session = true;
        }
        if !state.applied_parent
            && let Some(parent) = &s.parent
        {
            let parent_p = p.push(parent.clone());
            where_clauses.push(format!(
                "json_extract(s.configuration,'$.parentSessionId')=?{parent_p}"
            ));
            state.applied_parent = true;
        }
        if !state.joined_bindings && (s.cwd.is_some() || s.project.is_some()) {
            from_clause.push_str(
                " JOIN workspace_bindings b ON b.id=json_extract(s.configuration,'$.workspace.id')",
            );
            state.joined_bindings = true;
        }
        if !state.applied_cwd
            && let Some(cwd) = &s.cwd
        {
            let cwd_p = p.push(cwd.clone());
            where_clauses.push(format!("json_extract(b.workspace_json,'$.path')=?{cwd_p}"));
            state.applied_cwd = true;
        }
        if !state.applied_project
            && let Some(project) = &s.project
        {
            let proj_p = p.push(project.clone());
            where_clauses.push(format!(
                "json_extract(b.workspace_json,'$.projectId')=?{proj_p}"
            ));
            state.applied_project = true;
        }
        if s.grouped_only && !state.joined_groups {
            where_clauses.push(format!(
                "EXISTS(SELECT 1 FROM agent_session_group_members gm WHERE gm.owner=?{owner_p} AND gm.session=s.id)"
            ));
        }
        if !state.joined_controls && !matches!(s.side, SideQuestions::Any) {
            from_clause.push_str(&format!(
                " LEFT JOIN agent_catalog_controls k ON k.owner=?{owner_p} AND k.session=s.id"
            ));
            state.joined_controls = true;
        }
        if !state.joined_room {
            match s.room {
                Some(true) => {
                    from_clause.push_str(&format!(
                        " JOIN agent_rooms room ON room.owner=?{owner_p} AND room.session=s.id"
                    ));
                    state.joined_room = true;
                }
                Some(false) => {
                    from_clause.push_str(&format!(
                        " LEFT JOIN agent_rooms room ON room.owner=?{owner_p} AND room.session=s.id"
                    ));
                    where_clauses.push("room.session IS NULL".to_owned());
                    state.joined_room = true;
                }
                None => {}
            }
        }
        where_clauses.push(format!(
            "s.id>=?{prefix_lo_p} AND s.id<?{prefix_hi_p} AND substr(s.id,1,length(?{prefix_lo_p}))=?{prefix_lo_p}"
        ));
        where_clauses.push(
            "NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1)"
                .to_owned(),
        );
        if let Some(prefix) = &s.prefix {
            let sub_p = p.push(prefix.clone());
            where_clauses.push(format!("substr(s.id,1,length(?{sub_p}))=?{sub_p}"));
        }
        if !s.title.is_empty() {
            let title_p = p.push(s.title.clone());
            where_clauses.push(format!(
                "instr(COALESCE(json_extract(s.configuration,'$.title'),''),?{title_p})>0"
            ));
        }
        match s.archive_mode {
            1 => where_clauses.push("s.archived=0".to_owned()),
            2 => where_clauses.push("s.archived=1".to_owned()),
            _ => {}
        }
        if let SideQuestions::Of(parent) = &s.side {
            let side_parent_p = p.push(parent.clone());
            where_clauses.push(format!(
                "COALESCE(json_extract(k.lineage,'$.origin.side'),json_extract(k.lineage,'$.branch.side'))=1 AND COALESCE(json_extract(k.lineage,'$.origin.parent_session_id'),json_extract(k.lineage,'$.branch.parent_session_id'))=?{side_parent_p}"
            ));
        }
        if s.exclude_incognito {
            where_clauses
                .push("COALESCE(json_extract(s.configuration,'$.incognito'),0)=0".to_owned());
        }
        if s.exclude_scheduled {
            where_clauses.push("json_extract(s.configuration,'$.scheduleId') IS NULL".to_owned());
        }
        if include_roots_only && s.roots_only {
            if s.title.is_empty() && !matches!(s.activity, ActivityFilter::NeedsYou) {
                where_clauses.push(format!("({HOME_ROOM}) IS NULL"));
            }
            let chat = baka_chat(prefix_lo_p);
            where_clauses.push(format!(
                "(json_extract(s.configuration,'$.parentSessionId') IS NULL
                  OR s.catalog_unpinned=0
                  OR NOT EXISTS (
                      SELECT 1 FROM session_control p
                      JOIN session_creations pr ON pr.session_id=p.id AND pr.ready=1 AND pr.visible=1
                      WHERE p.id=json_extract(s.configuration,'$.parentSessionId') AND p.archived=0
                        AND NOT EXISTS(SELECT 1 FROM session_retirements pd WHERE pd.session_id=p.id AND pd.remove_session=1))
                  OR (json_extract(s.configuration,'$.scheduleId') IS NULL AND ({chat})))"
            ));
        }
    }
    // Build a scope-specific keys CTE with fixed predicates so SQLite uses
    // selective indexes (PK, session_catalog_children, workspace_bindings_path,
    // agent_session_group_members, agent_interaction_pending) instead of
    // scanning every session behind nullable OR guards.
    fn build_keys_cte(&self, exact_id: Option<&str>) -> (String, SqlParams) {
        let s = &self.spec;
        let mut p = SqlParams::new();
        let owner_p = p.push(s.owner_key.clone());
        let prefix_lo_p = p.push(s.id_prefix.clone());
        let prefix_hi_p = p.push(s.id_prefix_upper.clone());

        let mut from_clause = String::new();
        let mut where_clauses: Vec<String> = Vec::new();
        let mut state = ScopeJoinState::default();

        if let Some(id) = exact_id {
            let id_p = p.push(id.to_owned());
            from_clause.push_str("FROM session_control s");
            where_clauses.push(format!("s.id=?{id_p}"));
        } else if let Some(scope_id) = &s.session {
            let scope_p = p.push(scope_id.clone());
            from_clause.push_str("FROM session_control s");
            where_clauses.push(format!("s.id=?{scope_p}"));
            state.applied_session = true;
        } else if matches!(s.activity, ActivityFilter::NeedsYou) {
            from_clause.push_str(NEEDS_YOU_CANDIDATES);
        } else if matches!(s.activity, ActivityFilter::Active) {
            from_clause.push_str(&format!(
                "FROM (SELECT DISTINCT session FROM agent_catalog_runs INDEXED BY agent_catalog_runs_live_only WHERE owner=?{owner_p} AND live=1) active CROSS JOIN session_control s ON s.id=active.session"
            ));
        } else if matches!(s.activity, ActivityFilter::ActiveOrUnread) {
            from_clause.push_str(&format!(
                "FROM (SELECT session FROM agent_catalog_runs INDEXED BY agent_catalog_runs_live_only WHERE owner=?{owner_p} AND live=1                 UNION SELECT a.session FROM agent_catalog_sessions a LEFT JOIN agent_catalog_controls ck ON ck.owner=a.owner AND ck.session=a.session LEFT JOIN agent_rooms room ON room.owner=a.owner AND room.session=a.session WHERE a.owner=?{owner_p} AND CASE WHEN room.session IS NOT NULL THEN COALESCE(a.unread_count,0)>0 ELSE (a.terminal_sequence>COALESCE(ck.read_through,0) OR a.last_sequence>COALESCE(ck.read_through,0)) END                 UNION SELECT w.session FROM agent_catalog_runs w LEFT JOIN agent_catalog_controls ck ON ck.owner=w.owner AND ck.session=w.session WHERE w.owner=?{owner_p} AND w.late_sequence>COALESCE(ck.read_through,0)                 UNION SELECT r.session FROM agent_history_snapshot_adoptions ha JOIN agent_run_specs r ON r.run=ha.run WHERE r.owner=?{owner_p}) cand CROSS JOIN session_control s ON s.id=cand.session"
            ));
        } else if let Some(parent) = &s.parent {
            let parent_p = p.push(parent.clone());
            from_clause.push_str("FROM session_control s");
            where_clauses.push(format!(
                "json_extract(s.configuration,'$.parentSessionId')=?{parent_p}"
            ));
            state.applied_parent = true;
        } else if let Some(cwd) = &s.cwd {
            let cwd_p = p.push(cwd.clone());
            from_clause.push_str("FROM workspace_bindings b CROSS JOIN session_control s ON json_extract(s.configuration,'$.workspace.id')=b.id");
            where_clauses.push(format!("json_extract(b.workspace_json,'$.path')=?{cwd_p}"));
            state.joined_bindings = true;
            state.applied_cwd = true;
        } else if let Some(project) = &s.project {
            let proj_p = p.push(project.clone());
            from_clause.push_str("FROM workspace_bindings b CROSS JOIN session_control s ON json_extract(s.configuration,'$.workspace.id')=b.id");
            where_clauses.push(format!(
                "json_extract(b.workspace_json,'$.projectId')=?{proj_p}"
            ));
            state.joined_bindings = true;
            state.applied_project = true;
        } else if s.grouped_only {
            from_clause.push_str(
                "FROM agent_session_group_members gm CROSS JOIN session_control s ON s.id=gm.session",
            );
            where_clauses.push(format!("gm.owner=?{owner_p}"));
            state.joined_groups = true;
        } else {
            from_clause.push_str("FROM session_control s");
        }

        from_clause.push_str(
            " JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1",
        );
        self.append_scope_predicates(
            &mut p,
            ScopeParamRefs {
                owner_p,
                prefix_lo_p,
                prefix_hi_p,
            },
            &mut from_clause,
            &mut where_clauses,
            &mut state,
            true,
        );
        from_clause.push_str(&format!(
            " LEFT JOIN agent_catalog_sessions a ON a.owner=?{owner_p} AND a.session=s.id"
        ));
        if matches!(s.activity, ActivityFilter::ActiveOrUnread) {
            if !state.joined_controls {
                from_clause.push_str(&format!(
                    " LEFT JOIN agent_catalog_controls k ON k.owner=?{owner_p} AND k.session=s.id"
                ));
                state.joined_controls = true;
            }
            if !state.joined_room {
                from_clause.push_str(&format!(
                    " LEFT JOIN agent_rooms room ON room.owner=?{owner_p} AND room.session=s.id"
                ));
            }
        }
        let needs_source =
            !matches!(s.activity, ActivityFilter::All) || matches!(s.side, SideQuestions::Hidden);
        if needs_source {
            from_clause.push_str(&format!(
                " LEFT JOIN agent_namespaces ns ON ns.owner=?{owner_p} AND ns.session=s.id LEFT JOIN agent_session_history source ON source.sequence=(SELECT marker.sequence FROM agent_session_history marker INDEXED BY agent_session_history_historical WHERE marker.namespace_id=ns.id AND marker.historical=1 ORDER BY marker.sequence DESC LIMIT 1)"
            ));
        }

        let tucked_expr = if matches!(s.side, SideQuestions::Hidden) {
            "(COALESCE(json_extract(k.lineage,'$.origin.side'),json_extract(k.lineage,'$.branch.side'),0)=1             AND EXISTS(SELECT 1 FROM session_control p WHERE p.id=COALESCE(json_extract(k.lineage,'$.origin.parent_session_id'),json_extract(k.lineage,'$.branch.parent_session_id'))              AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=p.id AND d.remove_session=1)))"
        } else {
            "0"
        };

        let pending_exists = format!(
            "EXISTS(SELECT 1 FROM agent_interaction_pending p             JOIN agent_interaction_requests q ON q.request=p.request             JOIN agent_run_specs spec ON spec.run=q.run             JOIN agent_catalog_runs pending_run ON pending_run.run=q.run             WHERE p.session=base.id AND spec.owner=?{owner_p} AND pending_run.live=1               AND pending_run.admission_sequence>COALESCE(base.source_seq,0))"
        );
        let active_exists = format!(
            "EXISTS(SELECT 1 FROM agent_catalog_runs w WHERE w.owner=?{owner_p} AND w.session=base.id AND w.admission_sequence>COALESCE(base.source_seq,0) AND w.live=1)"
        );
        let active_or_unread_expr = if matches!(s.activity, ActivityFilter::ActiveOrUnread) {
            format!(
                "(EXISTS(SELECT 1 FROM agent_catalog_runs w WHERE w.owner=?{owner_p} AND w.session=s.id AND w.admission_sequence>COALESCE(source.sequence,0) AND (w.live=1 OR w.late_sequence>COALESCE(k.read_through,0))) OR CASE WHEN room.session IS NOT NULL THEN COALESCE(a.unread_count,0)>0 WHEN source.run IS NULL THEN COALESCE(a.terminal_sequence,0)>COALESCE(k.read_through,0) ELSE COALESCE(source.sequence,0)>COALESCE(k.read_through,0) OR EXISTS(SELECT 1 FROM agent_catalog_runs unread_run WHERE unread_run.owner=?{owner_p} AND unread_run.session=s.id AND unread_run.admission_sequence>source.sequence AND unread_run.terminal_sequence>max(COALESCE(k.read_through,0),source.sequence)) END)"
            )
        } else {
            "1".to_owned()
        };
        let selected_where = match s.activity {
            ActivityFilter::NeedsYou => {
                where_clauses.push(NEEDS_YOU.clone());
                String::new()
            }
            ActivityFilter::Active => {
                if matches!(s.side, SideQuestions::Hidden) {
                    format!("WHERE {active_exists} AND (tucked=0 OR {pending_exists})")
                } else {
                    format!("WHERE {active_exists}")
                }
            }
            ActivityFilter::ActiveOrUnread => {
                if matches!(s.side, SideQuestions::Hidden) {
                    format!("WHERE active_or_unread=1 AND (tucked=0 OR {pending_exists})")
                } else {
                    "WHERE active_or_unread=1".to_owned()
                }
            }
            ActivityFilter::All => {
                if matches!(s.side, SideQuestions::Hidden) {
                    format!("WHERE tucked=0 OR {pending_exists}")
                } else {
                    String::new()
                }
            }
        };

        let source_seq_expr = if needs_source { "source.sequence" } else { "0" };
        let sql = format!(
            "WITH base AS ( SELECT s.id, s.catalog_unpinned AS unpinned, {source_seq_expr} AS source_seq, {tucked_expr} AS tucked, {active_or_unread_expr} AS active_or_unread, -max(s.created_at, COALESCE(a.activity_at, 0)) AS recency {from_clause} WHERE {} ), selected AS (SELECT unpinned,recency,id FROM base {selected_where})",
            where_clauses.join(" AND ")
        );
        (sql, p)
    }
    fn revision(
        &self,
        c: &Connection,
        scope: &CatalogScope,
        filter: &Filter,
    ) -> Result<String, StoreError> {
        let root_revision: i64 = c
            .prepare_cached("SELECT revision FROM session_catalog_revision WHERE singleton=1")?
            .query_row([], |r| r.get(0))?;
        let (agent_revision, message_revision): (i64, i64) = c
            .prepare_cached(
                "SELECT revision, message_revision FROM agent_catalog_revision WHERE singleton=1",
            )?
            .query_row([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(content_digest(&serde_json::to_vec(&(
            "maka.agent-catalog.v1",
            unsigned_integer(root_revision)?,
            unsigned_integer(agent_revision)?,
            unsigned_integer(message_revision)?,
            &self.catalog.owner,
            &self.catalog.id_prefix,
            scope,
            filter,
        ))?))
    }
    fn structure_revision(
        &self,
        c: &Connection,
        scope: &CatalogScope,
        filter: &Filter,
    ) -> Result<String, StoreError> {
        let root_revision: i64 = c
            .prepare_cached("SELECT revision FROM session_catalog_revision WHERE singleton=1")?
            .query_row([], |r| r.get(0))?;
        let agent_revision: i64 = c
            .prepare_cached("SELECT revision FROM agent_catalog_revision WHERE singleton=1")?
            .query_row([], |r| r.get(0))?;
        Ok(content_digest(&serde_json::to_vec(&(
            "maka.agent-catalog-structure.v1",
            unsigned_integer(root_revision)?,
            unsigned_integer(agent_revision)?,
            &self.catalog.owner,
            &self.catalog.id_prefix,
            scope,
            filter,
        ))?))
    }
    // Drive from agent_history_snapshot_adoptions + agent_history_snapshot_catalog
    // so steady-state reads with up-to-date snapshot summaries return immediately
    // without probing agent_namespaces or agent_session_history.
    fn stale_catalog_sources(&self, c: &Connection) -> Result<Vec<Snapshot>, StoreError> {
        let s = &self.spec;
        let mut p = SqlParams::new();
        let owner_p = p.push(s.owner_key.clone());
        let prefix_lo_p = p.push(s.id_prefix.clone());
        let prefix_hi_p = p.push(s.id_prefix_upper.clone());
        let version_p = p.push(i64::from(snapshot_catalog::VERSION));
        let mut from_clause = "FROM agent_history_snapshot_adoptions source_adoption             LEFT JOIN agent_history_snapshot_catalog source_summary ON source_summary.snapshot=source_adoption.snapshot             CROSS JOIN agent_run_specs spec ON spec.run=source_adoption.run             CROSS JOIN agent_namespaces ns ON ns.owner=spec.owner AND ns.session=spec.session             CROSS JOIN session_control s ON s.id=spec.session             CROSS JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1             CROSS JOIN agent_session_history source               ON source.sequence=(SELECT MAX(marker.sequence) FROM agent_session_history marker INDEXED BY agent_session_history_historical WHERE marker.namespace_id=ns.id AND marker.historical=1)               AND source.namespace_id=ns.id               AND source.run=source_adoption.run"
            .to_owned();
        let mut where_clauses = vec![
            format!(
                "(source_summary.snapshot IS NULL OR (typeof(json_extract(source_summary.summary_json,'$.version'))='integer' AND json_extract(source_summary.summary_json,'$.version')!=?{version_p}))"
            ),
            format!("spec.owner=?{owner_p}"),
        ];
        let mut state = ScopeJoinState::default();
        self.append_scope_predicates(
            &mut p,
            ScopeParamRefs {
                owner_p,
                prefix_lo_p,
                prefix_hi_p,
            },
            &mut from_clause,
            &mut where_clauses,
            &mut state,
            true,
        );
        if matches!(s.activity, ActivityFilter::NeedsYou) {
            where_clauses.push(NEEDS_YOU.clone());
        }
        let sql = format!(
            "SELECT s.id, source.run {from_clause} WHERE {}",
            where_clauses.join(" AND ")
        );
        let rows: Vec<(String, String)> = c
            .prepare_cached(&sql)?
            .query_map(params_from_iter(p.0), |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut stale = Vec::with_capacity(rows.len());
        for (session, run) in rows {
            let marker: RunId = serde_json::from_value(Value::String(run))?;
            let history = SessionHistory::new(
                self.catalog.data.clone(),
                self.catalog.owner.clone(),
                session,
            );
            stale.push(history.catalog_source_in_snapshot(c, marker)?);
        }
        Ok(stale)
    }
    fn key(&self, c: &Connection, id: &str) -> Result<Option<Key>, StoreError> {
        let (cte, p) = self.build_keys_cte(Some(id));
        let sql = format!("{cte} SELECT unpinned,recency,id FROM selected");
        Ok(c.prepare_cached(&sql)?
            .query_row(params_from_iter(p.0), |r| {
                Ok(Key {
                    unpinned: r.get(0)?,
                    recency: r.get(1)?,
                    id: r.get(2)?,
                })
            })
            .optional()?)
    }
    fn keys(
        &self,
        c: &Connection,
        key: Option<&Key>,
        operator: &str,
        reverse: bool,
        limit: u32,
    ) -> Result<Vec<Key>, StoreError> {
        let (cte, mut p) = self.build_keys_cte(None);
        let position = if let Some(key) = key {
            let u_p = p.push(i64::from(key.unpinned));
            let r_p = p.push(key.recency);
            let i_p = p.push(key.id.clone());
            format!("WHERE (unpinned,recency,id){operator}(?{u_p},?{r_p},?{i_p})")
        } else {
            String::new()
        };
        let limit_p = p.push(i64::from(limit));
        let order = if reverse { "DESC" } else { "ASC" };
        let sql = format!(
            "{cte} SELECT unpinned,recency,id FROM selected {position} ORDER BY unpinned {order},recency {order},id {order} LIMIT ?{limit_p}",
        );
        let mut keys = c
            .prepare_cached(&sql)?
            .query_map(params_from_iter(p.0), |r| {
                Ok(Key {
                    unpinned: r.get(0)?,
                    recency: r.get(1)?,
                    id: r.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        if reverse {
            keys.reverse();
        }
        Ok(keys)
    }
    fn pending_count(&self, c: &Connection) -> Result<u64, StoreError> {
        let s = &self.spec;
        let mut p = SqlParams::new();
        let owner_p = p.push(s.owner_key.clone());
        let prefix_lo_p = p.push(s.id_prefix.clone());
        let prefix_hi_p = p.push(s.id_prefix_upper.clone());
        let mut from_clause = format!(
            "{NEEDS_YOU_CANDIDATES} CROSS JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1"
        );
        let mut where_clauses = Vec::new();
        let mut state = ScopeJoinState::default();
        self.append_scope_predicates(
            &mut p,
            ScopeParamRefs {
                owner_p,
                prefix_lo_p,
                prefix_hi_p,
            },
            &mut from_clause,
            &mut where_clauses,
            &mut state,
            false,
        );
        from_clause.push_str(&format!(
            " LEFT JOIN agent_namespaces ns ON ns.owner=?{owner_p} AND ns.session=s.id             LEFT JOIN agent_session_history source ON source.sequence=(SELECT marker.sequence FROM agent_session_history marker INDEXED BY agent_session_history_historical WHERE marker.namespace_id=ns.id AND marker.historical=1 ORDER BY marker.sequence DESC LIMIT 1)"
        ));
        where_clauses.push(NEEDS_YOU.clone());
        let sql = format!(
            "SELECT COUNT(*) {from_clause} WHERE {}",
            where_clauses.join(" AND ")
        );
        let count: i64 = c
            .prepare_cached(&sql)?
            .query_row(params_from_iter(p.0), |r| r.get(0))?;
        unsigned_integer(count)
    }
    fn children_total_count(&self, c: &Connection) -> Result<Option<u64>, StoreError> {
        let Some(parent) = &self.spec.parent else {
            return Ok(None);
        };
        let s = &self.spec;
        let mut p = SqlParams::new();
        let owner_p = p.push(s.owner_key.clone());
        let prefix_lo_p = p.push(s.id_prefix.clone());
        let prefix_hi_p = p.push(s.id_prefix_upper.clone());
        let parent_p = p.push(parent.clone());
        let mut from_clause = "FROM session_control s             JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1"
            .to_owned();
        let mut where_clauses = vec![format!(
            "json_extract(s.configuration,'$.parentSessionId')=?{parent_p}"
        )];
        let mut state = ScopeJoinState {
            applied_parent: true,
            ..ScopeJoinState::default()
        };
        self.append_scope_predicates(
            &mut p,
            ScopeParamRefs {
                owner_p,
                prefix_lo_p,
                prefix_hi_p,
            },
            &mut from_clause,
            &mut where_clauses,
            &mut state,
            false,
        );
        if matches!(s.side, SideQuestions::Hidden) {
            from_clause.push_str(&format!(
                " LEFT JOIN agent_namespaces ns ON ns.owner=?{owner_p} AND ns.session=s.id                 LEFT JOIN agent_session_history source ON source.sequence=(SELECT marker.sequence FROM agent_session_history marker INDEXED BY agent_session_history_historical WHERE marker.namespace_id=ns.id AND marker.historical=1 ORDER BY marker.sequence DESC LIMIT 1)"
            ));
            where_clauses.push(format!(
                "(NOT (COALESCE(json_extract(k.lineage,'$.origin.side'),json_extract(k.lineage,'$.branch.side'),0)=1                  AND EXISTS(SELECT 1 FROM session_control p WHERE p.id=COALESCE(json_extract(k.lineage,'$.origin.parent_session_id'),json_extract(k.lineage,'$.branch.parent_session_id'))                    AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=p.id AND d.remove_session=1)))                 OR EXISTS(SELECT 1 FROM agent_interaction_pending p                  JOIN agent_interaction_requests q ON q.request=p.request                  JOIN agent_run_specs spec ON spec.run=q.run                  JOIN agent_catalog_runs pending_run ON pending_run.run=q.run                  WHERE p.session=s.id AND spec.owner=?{owner_p} AND pending_run.live=1                    AND pending_run.admission_sequence>COALESCE(source.sequence,0)))"
            ));
        }
        let sql = format!(
            "SELECT COUNT(*) {from_clause} WHERE {}",
            where_clauses.join(" AND ")
        );
        let count: i64 = c
            .prepare_cached(&sql)?
            .query_row(params_from_iter(p.0), |r| r.get(0))?;
        Ok(Some(unsigned_integer(count)?))
    }
}

fn hydrate_records<S: AsRef<str>>(
    c: &Connection,
    catalog: &SessionCatalog,
    ids: &[S],
) -> Result<Vec<Record>, IndexedReadError> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let owner_key = catalog.owner_key()?;
    let id_prefix = &catalog.id_prefix;
    let id_prefix_upper = format!("{id_prefix}~");
    let ids_json = serde_json::to_string(&ids.iter().map(AsRef::as_ref).collect::<Vec<_>>())?;
    let rows = c
        .prepare_cached(&RECORDS_SQL)?
        .query_map(
            rusqlite::params![owner_key, id_prefix, id_prefix_upper, ids_json],
            Raw::read,
        )?
        .collect::<Result<Vec<_>, _>>()?;
    let mut records = Vec::with_capacity(rows.len());
    let mut stale = Vec::new();
    for mut raw in rows {
        let marker = raw
            .source_run
            .take()
            .map(|run| serde_json::from_value(Value::String(run)))
            .transpose()?;
        let source_unread = raw.source_unread;
        match planned::overlay(c, catalog, raw.decode()?, marker, source_unread) {
            Ok(record) => records.push(record),
            Err(IndexedReadError::NeedsRebuild(snapshots)) => stale.extend(snapshots),
            Err(IndexedReadError::Store(error)) => return Err(IndexedReadError::Store(error)),
        }
    }
    if !stale.is_empty() {
        return Err(IndexedReadError::NeedsRebuild(stale));
    }
    populate_ancestors(c, id_prefix, &mut records)?;
    Ok(records)
}

// Resolve ordered live ancestors and immediate parent title for non-root rows only.
// Root-only pages with no pinned children return immediately with zero extra queries.
fn populate_ancestors(
    c: &Connection,
    prefix: &str,
    records: &mut [Record],
) -> Result<(), StoreError> {
    if !records.iter().any(|r| {
        r.metadata
            .configuration
            .get("parentSessionId")
            .and_then(Value::as_str)
            .is_some()
    }) {
        return Ok(());
    }
    let mut stmt = c.prepare_cached(
        "SELECT json_extract(s.configuration,'$.parentSessionId'), COALESCE(json_extract(s.configuration,'$.title'),''),
                s.created_at, b.value_json IS NOT NULL, b.value_json ->> 'replacedAt'
         FROM session_control s
         JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1
         LEFT JOIN plugin_data b ON b.package_id='maka.baka' AND b.scope_id='profile' AND b.key=?2||'former/'||s.id
         WHERE s.id=?1 AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1)",
    )?;
    #[derive(Clone)]
    struct Ancestor {
        parent: Option<String>,
        title: String,
        created_at: u64,
        baka: bool,
        replaced_at: Option<u64>,
    }
    let mut cache = std::collections::HashMap::<String, Option<Ancestor>>::new();
    for record in records.iter_mut() {
        let Some(first_parent) = record
            .metadata
            .configuration
            .get("parentSessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            continue;
        };
        let mut seen = std::collections::HashSet::new();
        seen.insert(record.metadata.id.clone());
        let mut child_created_at = record.metadata.created_at;
        let mut cursor = Some(first_parent);
        let mut ancestors = Vec::new();
        let mut parent_title = None;
        while let Some(pid) = cursor {
            if ancestors.len() >= 16 || !seen.insert(pid.clone()) {
                break;
            }
            let entry = if let Some(cached) = cache.get(&pid) {
                cached.clone()
            } else {
                let row = stmt
                    .query_row([pid.as_str(), prefix], |r| {
                        Ok(Ancestor {
                            parent: r.get(0)?,
                            title: r.get(1)?,
                            created_at: r.get(2)?,
                            baka: r.get(3)?,
                            replaced_at: r.get(4)?,
                        })
                    })
                    .optional()?;
                cache.insert(pid.clone(), row.clone());
                row
            };
            let Some(ancestor) = entry else {
                break;
            };
            if ancestor.baka
                && ancestor
                    .replaced_at
                    .is_none_or(|end| child_created_at < end)
            {
                record.baka_chat.get_or_insert(false);
            }
            if ancestors.is_empty() {
                parent_title = Some(ancestor.title);
            }
            ancestors.push(pid);
            child_created_at = ancestor.created_at;
            cursor = ancestor.parent;
        }
        record.ancestor_ids = ancestors;
        record.parent_title = parent_title;
    }
    Ok(())
}

struct Raw {
    id: String,
    revision: i64,
    created: i64,
    updated: i64,
    archived: bool,
    configuration: String,
    binding_id: Option<String>,
    workspace: Option<String>,
    permission_epoch: Option<i64>,
    metadata_epoch: Option<i64>,
    control_revision: i64,
    read_message: Option<String>,
    lineage: Option<String>,
    unread: bool,
    tail: Option<String>,
    message_at: Option<i64>,
    preview: Option<String>,
    pending_since: Option<i64>,
    run: Option<String>,
    terminal: Option<String>,
    stopped: Option<bool>,
    run_blocked: Option<bool>,
    run_unknown: Option<bool>,
    run_cleanup: Option<bool>,
    late_sequence: Option<i64>,
    working: bool,
    blocked: bool,
    unknown: bool,
    cleanup: bool,
    late: bool,
    latest_schema: Option<u32>,
    control_schema: Option<u32>,
    source_run: Option<String>,
    source_unread: bool,
    room_revision: Option<i64>,
    has_active_children: bool,
    baka_chat: Option<bool>,
    group_id: Option<String>,
    home_room: Option<HomeRoom>,
    room_activity: RoomParticipantActivity,
    unread_count: i64,
    muted: bool,
    room_agents: Option<u32>,
}
impl Raw {
    fn read(r: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: r.get(0)?,
            revision: r.get(1)?,
            created: r.get(2)?,
            updated: r.get(3)?,
            archived: r.get(4)?,
            configuration: r.get(5)?,
            binding_id: r.get(6)?,
            workspace: r.get(7)?,
            permission_epoch: r.get(8)?,
            metadata_epoch: r.get(9)?,
            control_revision: r.get(10)?,
            read_message: r.get(11)?,
            lineage: r.get(12)?,
            unread: r.get(13)?,
            tail: r.get(14)?,
            message_at: r.get(15)?,
            preview: r.get(16)?,
            pending_since: r.get(17)?,
            run: r.get(18)?,
            terminal: r.get(19)?,
            stopped: r.get(20)?,
            run_blocked: r.get(21)?,
            run_unknown: r.get(22)?,
            run_cleanup: r.get(23)?,
            late_sequence: r.get(24)?,
            working: r.get(25)?,
            blocked: r.get(26)?,
            unknown: r.get(27)?,
            cleanup: r.get(28)?,
            late: r.get(29)?,
            latest_schema: r.get(30)?,
            control_schema: r.get(31)?,
            source_run: r.get(32)?,
            source_unread: r.get(33)?,
            room_revision: r.get(34)?,
            has_active_children: r.get(35)?,
            group_id: r.get(36)?,
            home_room: r.get(37)?,
            room_activity: read_member_activity(r, 38)?,
            unread_count: r.get(39)?,
            muted: r.get(40)?,
            room_agents: r.get(41)?,
            baka_chat: r.get(42)?,
        })
    }
    fn decode(self) -> Result<Record, StoreError> {
        if self
            .latest_schema
            .is_some_and(|schema| schema != SCHEMA_VERSION)
        {
            return Err(invalid("unsupported catalog Run schema"));
        }
        if self
            .control_schema
            .is_some_and(|schema| schema != CATALOG_SCHEMA_VERSION)
        {
            return Err(invalid("unsupported catalog decision schema"));
        }
        let configuration: Value = serde_json::from_str(&self.configuration)?;
        let binding = match (
            self.binding_id,
            self.workspace,
            self.permission_epoch,
            self.metadata_epoch,
        ) {
            (Some(id), Some(workspace), Some(permission_epoch), Some(metadata_epoch)) => {
                Some(WorkspaceBinding {
                    id: uuid::Uuid::parse_str(&id)
                        .map_err(|_| invalid("invalid catalog binding identity"))?,
                    workspace: serde_json::from_str(&workspace)?,
                    permission_epoch: unsigned_integer(permission_epoch)?,
                    metadata_epoch: unsigned_integer(metadata_epoch)?,
                })
            }
            (None, None, None, None) => None,
            _ => return Err(invalid("incomplete catalog workspace binding")),
        };
        let local_revision = unsigned_integer(self.revision)?;
        let revision = match (configuration.get("workspace"), binding.as_ref()) {
            (Some(value), Some(binding)) => {
                let reference: BindingRef = serde_json::from_value(value.clone())?;
                reference.validate().map_err(invalid)?;
                if reference.id != binding.id {
                    return Err(StoreError::EventConflict);
                }
                reference
                    .boundary_revision(0, binding.stamp())
                    .map_err(invalid)?;
                reference
                    .session_revision(local_revision, binding.metadata_epoch)
                    .map_err(invalid)?
            }
            (None, None) => local_revision,
            _ => return Err(invalid("catalog Session binding unavailable")),
        };
        let latest = self
            .run
            .map(|run| -> Result<RunStatus, StoreError> {
                Ok(RunStatus {
                    run: serde_json::from_value(Value::String(run))?,
                    terminal: self
                        .terminal
                        .map(|s| serde_json::from_str(&s))
                        .transpose()?,
                    stopped: self
                        .stopped
                        .ok_or_else(|| invalid("Run stopped index absent"))?,
                    blocked: self
                        .run_blocked
                        .ok_or_else(|| invalid("Run blocker index absent"))?,
                    unknown_effects: self
                        .run_unknown
                        .ok_or_else(|| invalid("Run effect index absent"))?,
                    cleanup_pending: self
                        .run_cleanup
                        .ok_or_else(|| invalid("Run cleanup index absent"))?,
                    late_sequence: unsigned_integer(
                        self.late_sequence
                            .ok_or_else(|| invalid("Run late index absent"))?,
                    )?,
                })
            })
            .transpose()?;
        let last_message = match (self.tail, self.message_at) {
            (Some(tail_message_id), Some(recorded_at)) => Some(Message {
                tail_message_id,
                recorded_at: unsigned_integer(recorded_at)?,
                preview: self.preview,
            }),
            (None, None) => None,
            _ => return Err(invalid("catalog message index incomplete")),
        };
        let room_revision = self.room_revision.map(unsigned_integer).transpose()?;
        let is_room = room_revision.is_some();
        let unread_count = if is_room {
            unsigned_integer(self.unread_count)?
        } else {
            0
        };
        Ok(Record {
            is_room,
            home_room: self.home_room,
            room_activity: self.room_activity,
            room_agents: self.room_agents,
            room_revision,
            muted: self.muted,
            has_active_children: self.has_active_children,
            baka_chat: self.baka_chat,
            ancestor_ids: Vec::new(),
            parent_title: None,
            group_id: self.group_id,
            metadata: SessionRecord {
                id: self.id,
                revision,
                created_at: unsigned_integer(self.created)?,
                updated_at: unsigned_integer(self.updated)?
                    .max(last_message.as_ref().map_or(0, |m| m.recorded_at)),
                archived: self.archived,
                configuration,
                workspace_binding: binding,
                configuration_digest: content_digest(self.configuration.as_bytes()),
            },
            control_revision: unsigned_integer(self.control_revision)?,
            status: Status {
                latest,
                working: self.working,
                blocked: self.blocked,
                unknown_effects: self.unknown,
                cleanup_pending: self.cleanup,
                late_evidence: self.late,
                pending_interaction_since: self.pending_since.map(unsigned_integer).transpose()?,
            },
            read_state: ReadState {
                has_unread: if is_room {
                    unread_count > 0
                } else {
                    self.unread || self.late
                },
                unread_count,
                last_read_message_id: self.read_message,
            },
            last_message,
            lineage: self.lineage.map(|s| serde_json::from_str(&s)).transpose()?,
        })
    }
}

pub(super) fn revision(
    c: &Connection,
    catalog: &SessionCatalog,
    scope: &CatalogScope,
    filter: &Filter,
) -> Result<String, StoreError> {
    Selection::new(catalog, scope, filter)?.revision(c, scope, filter)
}

pub(super) fn structure_revision(
    c: &Connection,
    catalog: &SessionCatalog,
    scope: &CatalogScope,
    filter: &Filter,
) -> Result<String, StoreError> {
    Selection::new(catalog, scope, filter)?.structure_revision(c, scope, filter)
}

pub(super) fn record(
    c: &Connection,
    read: ReadRecord,
) -> Result<IndexedRead<Option<Record>>, StoreError> {
    read.catalog.check_session(&read.session)?;
    match hydrate_records(c, &read.catalog, &[read.session]) {
        Ok(sessions) => Ok(IndexedRead::Ready(sessions.into_iter().next())),
        Err(IndexedReadError::NeedsRebuild(snapshots)) => Ok(IndexedRead::NeedsRebuild(snapshots)),
        Err(IndexedReadError::Store(error)) => Err(error),
    }
}

pub(super) fn metadata_batch(
    c: &Connection,
    catalog: &SessionCatalog,
    session_ids: &[String],
) -> Result<Vec<SessionMetadata>, StoreError> {
    if session_ids.len() > 128 {
        return Err(invalid("session metadata batch size must be 0..=128"));
    }
    if session_ids.is_empty() {
        return Ok(Vec::new());
    }
    let owner_key = catalog.owner_key()?;
    let ids_json = serde_json::to_string(session_ids)?;
    let mut rows: Vec<SessionMetadata> = c
        .prepare_cached(&format!(
            "SELECT s.id, room.session IS NOT NULL,
                    COALESCE(json_extract(s.configuration,'$.title'),''),
                    COALESCE(json_extract(b.workspace_json,'$.path'), json_extract(s.configuration,'$.workspace.path')),
                    json_extract(s.configuration,'$.parentSessionId'),
                    s.archived, {HOME_ROOM}
             FROM json_each(?2) ids
             CROSS JOIN session_control s ON s.id=ids.value
             JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1
             LEFT JOIN workspace_bindings b ON b.id=json_extract(s.configuration,'$.workspace.id')
             LEFT JOIN agent_rooms room ON room.owner=?1 AND room.session=s.id
             WHERE NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1)",
        ))?
        .query_map(rusqlite::params![owner_key, ids_json], |r| {
            Ok(SessionMetadata {
                id: r.get(0)?,
                is_room: r.get(1)?,
                title: r.get(2)?,
                workspace_path: r.get(3)?,
                parent_session_id: r.get(4)?,
                ancestor_ids: Vec::new(),
                archived: r.get(5)?,
                home_room: r.get(6)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;

    if rows.iter().any(|row| row.parent_session_id.is_some()) {
        let mut stmt = c.prepare_cached(
            "SELECT json_extract(s.configuration,'$.parentSessionId')
             FROM session_control s
             JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1
             WHERE s.id=?1
               AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1)",
        )?;
        let mut cache: std::collections::HashMap<String, Option<Option<String>>> =
            std::collections::HashMap::new();
        for row in &mut rows {
            let Some(first_parent) = row.parent_session_id.clone() else {
                continue;
            };
            let mut seen = std::collections::HashSet::new();
            seen.insert(row.id.clone());
            let mut cursor = Some(first_parent);
            let mut ancestors = Vec::new();
            while let Some(pid) = cursor {
                if ancestors.len() >= 16 || !seen.insert(pid.clone()) {
                    break;
                }
                let entry = if let Some(cached) = cache.get(&pid) {
                    cached.clone()
                } else {
                    let next: Option<Option<String>> =
                        stmt.query_row([&pid], |r| r.get(0)).optional()?;
                    cache.insert(pid.clone(), next.clone());
                    next
                };
                let Some(next_parent) = entry else {
                    break;
                };
                ancestors.push(pid);
                cursor = next_parent;
            }
            row.ancestor_ids = ancestors;
        }
    }
    Ok(rows)
}

pub(super) fn page(c: &Connection, read: ReadPage) -> Result<IndexedRead<Page>, StoreError> {
    if !(1..=256).contains(&read.limit) {
        return Err(invalid("catalog page size must be 1..=256"));
    }
    let selection = Selection::new(&read.catalog, &read.scope, &read.filter)?;
    let cursor = match &read.position {
        Position::Start => None,
        Position::At(id) | Position::After(id) | Position::Before(id) => {
            read.catalog.check_session(id)?;
            Some(id)
        }
    };
    let revision = selection.revision(c, &read.scope, &read.filter)?;
    if let Some(expected) = read.expected_revision
        && expected != revision
    {
        return Err(StoreError::RevisionConflict {
            expected,
            actual: revision,
        });
    }
    // Single-session reads need no cross-session recency sort; selection.records checks that session directly.
    if !matches!(read.scope, CatalogScope::Session(_)) {
        let stale = selection.stale_catalog_sources(c)?;
        if !stale.is_empty() {
            return Ok(IndexedRead::NeedsRebuild(stale));
        }
    }
    let anchor = cursor.map(|id| selection.key(c, id)).transpose()?.flatten();
    let reverse = matches!(read.position, Position::Before(_));
    let operator = if reverse {
        "<"
    } else if matches!(read.position, Position::At(_)) {
        ">="
    } else {
        ">"
    };
    let fetch_limit = read.limit + 1;
    let mut keys = selection.keys(c, anchor.as_ref(), operator, reverse, fetch_limit)?;
    let mut fell_back_at = false;
    if keys.is_empty() && matches!(read.position, Position::At(_)) && anchor.is_some() {
        keys = selection.keys(c, anchor.as_ref(), "<", true, fetch_limit)?;
        fell_back_at = true;
    }
    let effective_reverse = reverse || fell_back_at;
    let has_more = keys.len() > read.limit as usize;
    if has_more {
        if effective_reverse {
            // Reversed keys are returned in ASC order, so the extra older row sits at index 0.
            keys.remove(0);
        } else {
            keys.truncate(read.limit as usize);
        }
    }
    let previous_cursor = if let Some(first) = keys.first() {
        if effective_reverse {
            has_more.then(|| first.id.clone())
        } else if anchor.is_none() {
            None
        } else if matches!(read.position, Position::After(_)) {
            Some(first.id.clone())
        } else {
            (!selection.keys(c, Some(first), "<", true, 1)?.is_empty()).then(|| first.id.clone())
        }
    } else {
        None
    };
    let next_cursor = if let Some(last) = keys.last() {
        if fell_back_at {
            None
        } else if !effective_reverse {
            has_more.then(|| last.id.clone())
        } else if anchor.is_some() {
            Some(last.id.clone())
        } else {
            None
        }
    } else {
        None
    };
    let ids: Vec<&str> = keys.iter().map(|key| key.id.as_str()).collect();
    let sessions = match hydrate_records(c, &read.catalog, &ids) {
        Ok(sessions) => sessions,
        Err(IndexedReadError::NeedsRebuild(snapshots)) => {
            return Ok(IndexedRead::NeedsRebuild(snapshots));
        }
        Err(IndexedReadError::Store(error)) => return Err(error),
    };
    let pending_session_count = selection.pending_count(c)?;
    let total_count = selection.children_total_count(c)?;
    Ok(IndexedRead::Ready(Page {
        revision,
        sessions,
        pending_session_count,
        total_count,
        next_cursor,
        previous_cursor,
    }))
}

pub(super) fn page_by_id(
    c: &Connection,
    read: ReadPageById,
) -> Result<IndexedRead<IdPage>, StoreError> {
    if !(1..=256).contains(&read.limit) {
        return Err(invalid("catalog page size must be 1..=256"));
    }
    if read.after_id.is_some() && read.expected_revision.is_none() {
        return Err(invalid("catalog continuation requires original revision"));
    }
    if let Some(after) = &read.after_id {
        read.catalog.check_session(after)?;
    }
    let (scope, filter) = SessionCatalog::id_scan_scope_and_filter(read.id_prefix);
    let selection = Selection::new(&read.catalog, &scope, &filter)?;
    let revision = selection.revision(c, &scope, &filter)?;
    if let Some(expected) = read.expected_revision
        && expected != revision
    {
        return Err(StoreError::RevisionConflict {
            expected,
            actual: revision,
        });
    }
    let effective_prefix = match &scope {
        CatalogScope::IdPrefix(prefix) => prefix.as_str(),
        CatalogScope::Profile => read.catalog.id_prefix.as_str(),
        _ => unreachable!(),
    };
    let upper = format!("{effective_prefix}~");
    let fetch_limit = i64::from(read.limit + 1);
    let mut ids: Vec<String> = match read.after_id.as_deref() {
        Some(after) if after >= effective_prefix => c
            .prepare_cached(
                "SELECT s.id
                 FROM session_control s
                 JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1
                 WHERE s.id>?1 AND s.id<?2 AND substr(s.id,1,length(?3))=?3
                   AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1)
                 ORDER BY s.id
                 LIMIT ?4",
            )?
            .query_map(rusqlite::params![after, upper, effective_prefix, fetch_limit], |r| r.get(0))?
            .collect::<Result<_, _>>()?,
        _ => c
            .prepare_cached(
                "SELECT s.id
                 FROM session_control s
                 JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1
                 WHERE s.id>=?1 AND s.id<?2 AND substr(s.id,1,length(?1))=?1
                   AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1)
                 ORDER BY s.id
                 LIMIT ?3",
            )?
            .query_map(rusqlite::params![effective_prefix, upper, fetch_limit], |r| r.get(0))?
            .collect::<Result<_, _>>()?,
    };
    let has_more = ids.len() > read.limit as usize;
    if has_more {
        ids.truncate(read.limit as usize);
    }
    let next_after_id = has_more.then(|| ids.last().cloned()).flatten();
    let sessions = match hydrate_records(c, &read.catalog, &ids) {
        Ok(sessions) => sessions,
        Err(IndexedReadError::NeedsRebuild(snapshots)) => {
            return Ok(IndexedRead::NeedsRebuild(snapshots));
        }
        Err(IndexedReadError::Store(error)) => return Err(error),
    };
    Ok(IndexedRead::Ready(IdPage {
        revision,
        sessions,
        next_after_id,
    }))
}

pub(crate) fn records_in_snapshot(
    c: &Connection,
    catalog: &SessionCatalog,
    ids: &[String],
) -> Result<Vec<Record>, IndexedReadError> {
    let mut records = Vec::new();
    let mut stale = Vec::new();
    for chunk in ids.chunks(128) {
        for id in chunk {
            catalog.check_session(id)?;
        }
        match hydrate_records(c, catalog, chunk) {
            Ok(chunk_records) => records.extend(chunk_records),
            Err(IndexedReadError::NeedsRebuild(snapshots)) => stale.extend(snapshots),
            Err(IndexedReadError::Store(error)) => return Err(IndexedReadError::Store(error)),
        }
    }
    if !stale.is_empty() {
        return Err(IndexedReadError::NeedsRebuild(stale));
    }
    Ok(records)
}
