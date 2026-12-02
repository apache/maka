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

CREATE TABLE mirror_list_revision (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    revision TEXT NOT NULL
) STRICT;
INSERT INTO mirror_list_revision VALUES (1, lower(hex(randomblob(16))));

CREATE TABLE mirror_roots (
    root_id TEXT PRIMARY KEY,
    synced_cursor TEXT NOT NULL,
    last_synced_at_ms INTEGER NOT NULL,
    mirror_enabled INTEGER NOT NULL,
    list_revision TEXT NOT NULL
) STRICT;
CREATE TABLE mirror_projects (
    root_id TEXT NOT NULL REFERENCES mirror_roots ON DELETE CASCADE,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    path TEXT,
    repo_identity TEXT,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (root_id, project_id)
) WITHOUT ROWID, STRICT;
CREATE INDEX mirror_project_identity ON mirror_projects(repo_identity) WHERE repo_identity IS NOT NULL;
CREATE TABLE mirror_sessions (
    id INTEGER PRIMARY KEY,
    root_id TEXT NOT NULL REFERENCES mirror_roots ON DELETE CASCADE,
    session_id TEXT NOT NULL,
    project_id TEXT,
    title TEXT NOT NULL,
    kind INTEGER NOT NULL CHECK (kind IN (0, 1)),
    activity INTEGER NOT NULL CHECK (activity IN (0, 1, 2)),
    archived INTEGER NOT NULL,
    pending_approvals_count INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    history_revision TEXT NOT NULL DEFAULT (lower(hex(randomblob(16)))),
    UNIQUE (root_id, session_id)
) STRICT;
CREATE INDEX mirror_session_project ON mirror_sessions(root_id, project_id, updated_at_ms DESC, session_id);
CREATE INDEX mirror_session_timeline ON mirror_sessions(updated_at_ms DESC, root_id, session_id);
CREATE INDEX mirror_session_root_timeline ON mirror_sessions(root_id, updated_at_ms DESC, session_id);
CREATE TABLE mirror_messages (
    id INTEGER PRIMARY KEY,
    root_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    sequence INTEGER NOT NULL CHECK (sequence >= 0),
    source_message_id TEXT NOT NULL,
    body_offset INTEGER NOT NULL,
    role TEXT NOT NULL,
    body_text TEXT NOT NULL,
    created_at_ms INTEGER,
    UNIQUE (root_id, session_id, sequence),
    FOREIGN KEY (root_id, session_id) REFERENCES mirror_sessions(root_id, session_id) ON DELETE CASCADE
) STRICT;
CREATE TABLE mirror_approvals (
    root_id TEXT NOT NULL,
    request_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    summary TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (root_id, request_id),
    FOREIGN KEY (root_id, session_id) REFERENCES mirror_sessions(root_id, session_id) ON DELETE CASCADE
) WITHOUT ROWID, STRICT;
CREATE INDEX mirror_approval_session ON mirror_approvals(root_id, session_id, created_at_ms, request_id);
CREATE VIRTUAL TABLE mirror_messages_fts USING fts5(
    root_id UNINDEXED, session_id UNINDEXED, title, body_text, tokenize='unicode61'
);
INSERT INTO mirror_messages_fts(mirror_messages_fts,rank) VALUES('secure-delete',1);
-- Negative FTS rowids hold session titles, positive rowids hold message bodies.
CREATE TRIGGER mirror_title_insert AFTER INSERT ON mirror_sessions BEGIN
    INSERT INTO mirror_messages_fts(rowid,root_id,session_id,title,body_text)
    VALUES(-new.id,new.root_id,new.session_id,new.title,'');
END;
CREATE TRIGGER mirror_title_update AFTER UPDATE OF title ON mirror_sessions WHEN old.title<>new.title BEGIN
    UPDATE mirror_messages_fts SET title=new.title WHERE rowid=-new.id;
END;
CREATE TRIGGER mirror_title_delete AFTER DELETE ON mirror_sessions BEGIN
    DELETE FROM mirror_messages_fts WHERE rowid=-old.id;
END;
CREATE TRIGGER mirror_body_insert AFTER INSERT ON mirror_messages BEGIN
    INSERT INTO mirror_messages_fts(rowid,root_id,session_id,title,body_text)
    VALUES(new.id,new.root_id,new.session_id,'',new.body_text);
END;
CREATE TRIGGER mirror_body_update AFTER UPDATE OF body_text ON mirror_messages WHEN old.body_text<>new.body_text BEGIN
    UPDATE mirror_messages_fts SET body_text=new.body_text WHERE rowid=new.id;
END;
CREATE TRIGGER mirror_body_delete AFTER DELETE ON mirror_messages BEGIN
    DELETE FROM mirror_messages_fts WHERE rowid=old.id;
END;
PRAGMA user_version = 1;
