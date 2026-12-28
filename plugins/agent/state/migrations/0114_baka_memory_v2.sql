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

DROP TRIGGER IF EXISTS agent_memory_run_insert;
DROP TRIGGER IF EXISTS agent_memory_recall_change;
DROP TRIGGER IF EXISTS agent_memory_recall_version;
DROP TRIGGER IF EXISTS agent_memory_search_delete;
DROP TRIGGER IF EXISTS agent_memory_search_insert;
DROP TRIGGER IF EXISTS agent_memory_match_insert;

DROP VIEW IF EXISTS agent_memory_recall_current;

DROP INDEX IF EXISTS agent_memory_automatic_pending_usage;

DROP TABLE IF EXISTS agent_memory_automatic_receipts;
DROP TABLE IF EXISTS agent_memory_automatic_marks;
DROP TABLE IF EXISTS agent_memory_automatic_sessions;
DROP TABLE IF EXISTS agent_memory_relations;
DROP TABLE IF EXISTS agent_memory_recall_terms;
DROP TABLE IF EXISTS agent_memory_recall_keys;
DROP TABLE IF EXISTS agent_memory_search;
DROP TABLE IF EXISTS agent_memory_matches;
DROP TABLE IF EXISTS agent_memory_evidence;
DROP TABLE IF EXISTS agent_memory_versions;
DROP TABLE IF EXISTS agent_memories;
DROP TABLE IF EXISTS agent_memory_scopes;

CREATE TABLE baka_memories (
    id TEXT PRIMARY KEY,
    content TEXT NOT NULL CHECK(length(trim(content)) > 0),
    pinned INTEGER NOT NULL DEFAULT 0 CHECK(pinned IN (0, 1)),
    source TEXT NOT NULL CHECK(source IN ('user', 'baka')),
    source_session_id TEXT,
    source_message_id TEXT,
    expires_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX baka_memories_pinned ON baka_memories(pinned, created_at, id);
CREATE INDEX baka_memories_expires ON baka_memories(expires_at) WHERE expires_at IS NOT NULL;
CREATE INDEX baka_memories_updated ON baka_memories(updated_at DESC, id);

-- Single-row cache-invalidation metadata for hot-tier snapshots.
CREATE TABLE baka_memory_meta (
    singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
    data_version INTEGER NOT NULL DEFAULT 0,
    force_refresh_epoch INTEGER NOT NULL DEFAULT 0
);

INSERT INTO baka_memory_meta (singleton, data_version, force_refresh_epoch) VALUES (1, 0, 0);

-- Derived FTS5 index keyed by id (UNINDEXED) so VACUUM never breaks row linkage.
CREATE VIRTUAL TABLE baka_memory_terms USING fts5(
    id UNINDEXED,
    tokens,
    tokenize="ascii tokenchars '_'"
);

CREATE TRIGGER baka_memory_terms_delete AFTER DELETE ON baka_memories BEGIN
    DELETE FROM baka_memory_terms WHERE id = OLD.id;
END;
