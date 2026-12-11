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

CREATE TABLE agent_session_archives (
    namespace_id INTEGER PRIMARY KEY REFERENCES agent_namespaces(id) ON DELETE CASCADE,
    owner TEXT NOT NULL,
    session TEXT NOT NULL,
    format_version INTEGER NOT NULL DEFAULT 1 CHECK(format_version >= 1),
    archived_at_ms INTEGER NOT NULL CHECK(archived_at_ms >= 0),
    last_activity_ms INTEGER NOT NULL CHECK(last_activity_ms >= 0),
    fact_count INTEGER NOT NULL CHECK(fact_count >= 0),
    pruned_trace_facts INTEGER NOT NULL DEFAULT 0 CHECK(pruned_trace_facts >= 0),
    pruned_blob_bytes INTEGER NOT NULL DEFAULT 0 CHECK(pruned_blob_bytes >= 0),
    pruned_checked_min_blob_bytes INTEGER CHECK(pruned_checked_min_blob_bytes IS NULL OR pruned_checked_min_blob_bytes >= 0),
    uncompressed_bytes INTEGER NOT NULL CHECK(uncompressed_bytes >= 0),
    compressed_bytes INTEGER NOT NULL CHECK(compressed_bytes >= 0),
    tail_sequence INTEGER NOT NULL CHECK(tail_sequence >= 0),
    tail_prefix_digest BLOB NOT NULL CHECK(length(tail_prefix_digest) = 32),
    payload BLOB NOT NULL,
    UNIQUE(owner, session)
);
CREATE INDEX agent_session_archives_session ON agent_session_archives(session);

CREATE TABLE agent_catalog_messages_v92 (
    owner TEXT NOT NULL,
    session TEXT NOT NULL,
    sequence INTEGER NOT NULL,
    message TEXT NOT NULL,
    at INTEGER NOT NULL,
    preview TEXT,
    PRIMARY KEY(owner, session, sequence)
) WITHOUT ROWID;
INSERT INTO agent_catalog_messages_v92(owner, session, sequence, message, at, preview)
SELECT owner, session, sequence, message, at, preview FROM agent_catalog_messages;
DROP TABLE agent_catalog_messages;
ALTER TABLE agent_catalog_messages_v92 RENAME TO agent_catalog_messages;
CREATE INDEX agent_catalog_messages_time ON agent_catalog_messages(owner, session, at DESC, sequence DESC);
CREATE INDEX agent_catalog_messages_sequence ON agent_catalog_messages(sequence);

ALTER TABLE agent_recall_messages ADD COLUMN fact_id TEXT;
ALTER TABLE agent_recall_messages ADD COLUMN transcript_visible INTEGER NOT NULL DEFAULT 1;
