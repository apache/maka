-- Licensed to the Apache Software Foundation (ASF) under one
-- or more contributor license agreements.  See the NOTICE file
-- distributed with this work for additional information
-- regarding copyright ownership.  The ASF licenses this file
-- to you under the Apache License, Version 2.0 (the
-- "License"); you may not use this file except in compliance
-- with the License.  You may obtain a copy of the License at
--
--     http://www.apache.org/licenses/LICENSE-2.0
--
-- Unless required by applicable law or agreed to in writing,
-- software distributed under the License is distributed on an
-- "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
-- KIND, either express or implied.  See the License for the
-- specific language governing permissions and limitations
-- under the License.

CREATE TEMP TABLE v121_scheduled_worker_candidates(
    session TEXT PRIMARY KEY,
    owner TEXT,
    kind TEXT NOT NULL,
    remote_root TEXT,
    remote_binding TEXT
);

WITH RECURSIVE current_baka(id) AS MATERIALIZED (
    SELECT b.value_json ->> 'sessionId'
    FROM plugin_data b
    JOIN session_control bs ON bs.id = b.value_json ->> 'sessionId'
    WHERE b.package_id = 'maka.baka' AND b.scope_id = 'profile'
      AND b.value_json IS NOT NULL
      AND (b.key = 'baka' OR b.key GLOB 'ma_*_baka')
      AND b.value_json ->> 'sessionId' IS NOT NULL
      AND bs.archived = 0
), scheduled_sessions(id) AS MATERIALIZED (
    SELECT value_json ->> '$.task.effect.target.sessionId'
    FROM plugin_data
    WHERE package_id = 'maka.agent.scheduler' AND scope_id = 'profile'
      AND value_json IS NOT NULL
      AND (key GLOB 'task:*' OR key GLOB '*_task:*')
      AND value_json ->> '$.task.effect.kind' <> 'discovery'
      AND value_json ->> '$.task.status' = 'active'
      AND value_json ->> '$.task.effect.target.sessionId' IS NOT NULL
    UNION
    SELECT value_json ->> '$.pending.effect.target.sessionId'
    FROM plugin_data
    WHERE package_id = 'maka.agent.scheduler' AND scope_id = 'profile'
      AND value_json IS NOT NULL
      AND (key GLOB 'task:*' OR key GLOB '*_task:*')
      AND value_json ->> '$.pending.effect.kind' <> 'discovery'
      AND json_type(value_json, '$.pending') = 'object'
      AND value_json ->> '$.pending.effect.target.sessionId' IS NOT NULL
), live_watches(id) AS MATERIALIZED (
    SELECT substr(key, instr(key, 'watch/') + length('watch/'))
    FROM plugin_data
    WHERE package_id = 'maka.baka' AND scope_id = 'profile'
      AND value_json IS NOT NULL
      AND (key GLOB 'watch/*' OR key GLOB 'ma_*_watch/*')
), local_v120_archived(id) AS MATERIALIZED (
    SELECT substr(w.key, instr(w.key, 'watch/') + length('watch/'))
    FROM plugin_data w
    JOIN plugin_data b
      ON b.package_id = w.package_id AND b.scope_id = w.scope_id
     AND b.key = substr(w.key, 1, instr(w.key, 'watch/') - 1) || 'baka'
    JOIN current_baka cb ON cb.id = b.value_json ->> 'sessionId'
    WHERE w.package_id = 'maka.baka' AND w.scope_id = 'profile'
      AND w.value_json IS NOT NULL
      AND (w.key GLOB 'watch/*' OR w.key GLOB 'ma_*_watch/*')
      AND w.value_json ->> 'mode' = 'delegated'
      AND coalesce(w.value_json ->> 'adopted', 0) = 0
      AND (w.value_json ->> 'report' = 'archived' OR json_type(w.value_json, '$.report') = 'object')
), sides(parent, child) AS MATERIALIZED (
    SELECT coalesce(lineage ->> '$.origin.parent_session_id', lineage ->> '$.branch.parent_session_id'), session
    FROM agent_catalog_controls
    WHERE coalesce(lineage ->> '$.origin.side', lineage ->> '$.branch.side') = 1
), v118_tree(id) AS (
    SELECT s.id
    FROM current_baka b
    JOIN session_control s ON json_extract(s.configuration, '$.parentSessionId') = b.id
    WHERE s.id NOT IN (SELECT id FROM live_watches)
    UNION
    SELECT s.id
    FROM v118_tree t
    JOIN session_control s ON json_extract(s.configuration, '$.parentSessionId') = +t.id
    WHERE s.id NOT IN (SELECT id FROM live_watches)
    UNION
    SELECT sides.child
    FROM v118_tree t
    JOIN sides ON sides.parent = +t.id
    WHERE sides.child NOT IN (SELECT id FROM live_watches)
), local_v118_archived(id) AS MATERIALIZED (
    SELECT s.id
    FROM session_control s
    WHERE s.id IN (SELECT id FROM v118_tree)
      AND s.archived = 1
      AND s.updated_at = s.created_at
      AND s.catalog_unpinned = 1
      AND NOT EXISTS (SELECT 1 FROM session_retirements d WHERE d.session_id = s.id)
), remote_v120_candidates(id, remote_root, remote_binding) AS MATERIALIZED (
    SELECT w.session, w.route_json ->> 'root', w.route_json ->> 'bindingId'
    FROM agent_cross_root_watches w
    WHERE w.message GLOB 'work/*'
      AND coalesce(w.route_json ->> 'adopted', 0) = 0
      AND w.route_json ->> 'root' IS NOT NULL
      AND w.route_json ->> 'bindingId' IS NOT NULL
      AND (w.route_json ->> 'root') IN (
          SELECT source_root
          FROM agent_cross_root_inbox
          WHERE receipt_json = '{"Ok":null}'
      )
), candidates(session, kind, remote_root, remote_binding) AS (
    SELECT id, 'local_v120', NULL, NULL FROM local_v120_archived
    UNION ALL
    SELECT id, 'local_v118', NULL, NULL FROM local_v118_archived
    WHERE id NOT IN (SELECT id FROM local_v120_archived)
    UNION ALL
    SELECT id, 'remote_v120', remote_root, remote_binding FROM remote_v120_candidates
    WHERE id NOT IN (SELECT id FROM local_v120_archived)
      AND id NOT IN (SELECT id FROM local_v118_archived)
)
INSERT OR IGNORE INTO v121_scheduled_worker_candidates(session, owner, kind, remote_root, remote_binding)
SELECT s.id,
       (SELECT r.owner FROM agent_runs r WHERE r.session = s.id ORDER BY r.admission_sequence DESC LIMIT 1),
       c.kind,
       c.remote_root,
       c.remote_binding
FROM candidates c
JOIN session_control s ON s.id = c.session
JOIN session_creations sc ON sc.session_id = s.id AND sc.ready = 1 AND sc.visible = 1
WHERE s.archived = 1
  AND s.revision < 9007199254740991
  AND s.id IN (SELECT id FROM scheduled_sessions)
  AND NOT EXISTS (
      SELECT 1 FROM session_retirements d
      WHERE d.session_id = s.id AND (d.remove_session = 1 OR d.completed = 0)
  )
  AND NOT EXISTS (SELECT 1 FROM agent_rooms a WHERE a.session = s.id);
