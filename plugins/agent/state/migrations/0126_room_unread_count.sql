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

-- Persist Room unread counts on the catalog projection so catalog reads do not
-- scan agent_room_messages or parse message JSON on every refresh.
ALTER TABLE agent_catalog_sessions ADD COLUMN unread_count INTEGER NOT NULL DEFAULT 0;

INSERT OR IGNORE INTO agent_catalog_sessions(owner, session, last_sequence)
SELECT owner, session, MAX(sequence) FROM agent_room_messages GROUP BY owner, session;

UPDATE agent_catalog_sessions
SET unread_count = COALESCE((
    SELECT COUNT(*)
    FROM agent_room_messages m
    LEFT JOIN agent_catalog_controls k
      ON k.owner = m.owner AND k.session = m.session
    WHERE m.owner = agent_catalog_sessions.owner
      AND m.session = agent_catalog_sessions.session
      AND m.sequence > COALESCE(k.read_through, 0)
      AND m.deleted_at IS NULL
      AND COALESCE(json_extract(m.body_json, '$.author.kind'), '') <> 'human'
), 0)
WHERE EXISTS(
    SELECT 1 FROM agent_rooms r
    WHERE r.owner = agent_catalog_sessions.owner
      AND r.session = agent_catalog_sessions.session
);
