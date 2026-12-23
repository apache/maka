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

CREATE TABLE agent_recall_tool_stages (
    id INTEGER PRIMARY KEY REFERENCES agent_recall_messages(id) ON DELETE CASCADE,
    namespace_id INTEGER NOT NULL,
    sequence INTEGER NOT NULL,
    stage_key TEXT,
    stage_rank TEXT,
    superseded_from_sequence INTEGER
        CHECK(superseded_from_sequence IS NULL OR superseded_from_sequence >= sequence),
    superseded_until_sequence INTEGER
        CHECK(superseded_until_sequence IS NULL OR (
            superseded_from_sequence IS NOT NULL
            AND superseded_until_sequence > superseded_from_sequence
        )),
    CHECK((stage_key IS NULL) = (stage_rank IS NULL))
);

CREATE INDEX agent_recall_result_stages
    ON agent_recall_tool_stages(namespace_id, stage_key, superseded_from_sequence)
    WHERE stage_key IS NOT NULL AND superseded_until_sequence IS NULL;

CREATE TABLE agent_recall_stage_backfill (
    namespace_cursor INTEGER NOT NULL,
    last_namespace INTEGER NOT NULL
);
INSERT INTO agent_recall_stage_backfill
SELECT 0, (SELECT MAX(id) FROM agent_namespaces)
WHERE EXISTS(SELECT 1 FROM agent_recall_messages)
   OR EXISTS(SELECT 1 FROM agent_session_archives WHERE recall_slimmed = 0);

CREATE TRIGGER agent_recall_stage_insert AFTER INSERT ON agent_recall_tool_stages
WHEN NEW.superseded_from_sequence IS NOT NULL BEGIN
    UPDATE agent_recall_meta SET flags=(flags & ~48) | 32 | (16 * (NEW.superseded_until_sequence IS NULL))
    WHERE id=NEW.id;
END;
CREATE TRIGGER agent_recall_stage_update AFTER UPDATE OF superseded_from_sequence, superseded_until_sequence
ON agent_recall_tool_stages BEGIN
    UPDATE agent_recall_meta SET flags=(flags & ~48)
        | (32 * (NEW.superseded_from_sequence IS NOT NULL))
        | (16 * (NEW.superseded_from_sequence IS NOT NULL AND NEW.superseded_until_sequence IS NULL))
    WHERE id=NEW.id;
END;
CREATE TRIGGER agent_recall_stage_delete AFTER DELETE ON agent_recall_tool_stages
WHEN OLD.superseded_from_sequence IS NOT NULL BEGIN
    UPDATE agent_recall_meta SET flags=flags & ~48 WHERE id=OLD.id;
END;
CREATE TRIGGER agent_recall_meta_stage AFTER INSERT ON agent_recall_meta
WHEN EXISTS(SELECT 1 FROM agent_recall_tool_stages WHERE id=NEW.id AND superseded_from_sequence IS NOT NULL) BEGIN
    UPDATE agent_recall_meta SET flags=flags | 32 | (
        SELECT 16 * (superseded_until_sequence IS NULL) FROM agent_recall_tool_stages WHERE id=NEW.id
    ) WHERE id=NEW.id;
END;
