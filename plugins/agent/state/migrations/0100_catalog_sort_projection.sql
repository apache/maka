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

-- Persist per-(owner, session) catalog sort activity on agent_catalog_sessions
-- so sidebar ordering no longer re-derives recency across runs, messages, rooms,
-- and snapshots on every catalog page read.
ALTER TABLE agent_catalog_sessions ADD COLUMN activity_at INTEGER NOT NULL DEFAULT 0;

-- Split streaming message body updates out of agent_catalog_revision.revision so
-- interactive catalog subscriptions stay idle while assistant text streams, while
-- full-sync consumers still observe message_revision changes.
ALTER TABLE agent_catalog_revision ADD COLUMN message_revision INTEGER NOT NULL DEFAULT 0;

-- Ensure any session with a room message or adopted snapshot has an owner-scoped
-- agent_catalog_sessions row before backfilling activity_at.
INSERT OR IGNORE INTO agent_catalog_sessions(owner, session, last_sequence, terminal_sequence, activity_at)
SELECT DISTINCT owner, session, 0, 0, 0 FROM agent_room_messages;

INSERT OR IGNORE INTO agent_catalog_sessions(owner, session, last_sequence, terminal_sequence, activity_at)
SELECT DISTINCT r.owner, r.session, 0, 0, 0
FROM agent_history_snapshot_adoptions a
JOIN agent_run_specs r ON r.run = a.run;

UPDATE agent_catalog_sessions
SET activity_at = max(
    COALESCE((
        SELECT m.at
        FROM agent_catalog_runs admitted
        JOIN agent_catalog_messages m
          ON m.owner = admitted.owner
         AND m.session = admitted.session
         AND m.sequence = admitted.admission_sequence
        WHERE admitted.owner = agent_catalog_sessions.owner
          AND admitted.session = agent_catalog_sessions.session
          AND admitted.admission_sequence > COALESCE((
              SELECT MAX(marker.sequence)
              FROM agent_namespaces ns
              JOIN agent_session_history marker INDEXED BY agent_session_history_historical
                ON marker.namespace_id = ns.id AND marker.historical = 1
              WHERE ns.owner = agent_catalog_sessions.owner
                AND ns.session = agent_catalog_sessions.session
          ), 0)
        ORDER BY admitted.admission_sequence DESC
        LIMIT 1
    ), 0),
    COALESCE((
        SELECT m.at
        FROM agent_room_messages m
        WHERE m.owner = agent_catalog_sessions.owner
          AND m.session = agent_catalog_sessions.session
          AND EXISTS(
              SELECT 1 FROM agent_rooms r
              WHERE r.owner = agent_catalog_sessions.owner
                AND r.session = agent_catalog_sessions.session
          )
        ORDER BY m.sequence DESC
        LIMIT 1
    ), 0),
    COALESCE((
        SELECT CAST(json_extract(sc.summary_json, '$.summary.updatedAt') AS INTEGER)
        FROM agent_namespaces ns
        JOIN agent_session_history src
          ON src.namespace_id = ns.id
         AND src.sequence = (
             SELECT MAX(marker.sequence)
             FROM agent_session_history marker INDEXED BY agent_session_history_historical
             WHERE marker.namespace_id = ns.id AND marker.historical = 1
         )
        JOIN agent_history_snapshot_adoptions sa ON sa.run = src.run
        JOIN agent_history_snapshot_catalog sc ON sc.snapshot = sa.snapshot
        WHERE ns.owner = agent_catalog_sessions.owner
          AND ns.session = agent_catalog_sessions.session
    ), 0)
);

CREATE INDEX agent_catalog_sessions_activity
    ON agent_catalog_sessions(owner, activity_at DESC, session);

DROP TRIGGER IF EXISTS agent_catalog_messages_insert;
DROP TRIGGER IF EXISTS agent_catalog_messages_update;
DROP TRIGGER IF EXISTS agent_catalog_messages_delete;

CREATE TRIGGER agent_catalog_messages_insert AFTER INSERT ON agent_catalog_messages BEGIN
    UPDATE agent_catalog_revision SET message_revision=message_revision+1 WHERE singleton=1;
END;

CREATE TRIGGER agent_catalog_messages_update AFTER UPDATE ON agent_catalog_messages
WHEN OLD.message IS NOT NEW.message
  OR OLD.at IS NOT NEW.at
  OR OLD.preview IS NOT NEW.preview
BEGIN
    UPDATE agent_catalog_revision SET message_revision=message_revision+1 WHERE singleton=1;
END;

CREATE TRIGGER agent_catalog_messages_delete AFTER DELETE ON agent_catalog_messages BEGIN
    UPDATE agent_catalog_revision SET message_revision=message_revision+1 WHERE singleton=1;
END;
