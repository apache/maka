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

CREATE TABLE discovery_dossiers (
    owner TEXT NOT NULL,
    topic_id TEXT NOT NULL,
    title TEXT NOT NULL,
    workspace_json TEXT,
    previous_signal TEXT CHECK(previous_signal IN ('red','yellow','green')),
    signal TEXT NOT NULL CHECK(signal IN ('red','yellow','green','done')),
    priority_weight REAL NOT NULL DEFAULT 0.0,
    window_at INTEGER,
    revision INTEGER NOT NULL DEFAULT 1,
    summary_md TEXT NOT NULL,
    artifacts_json TEXT NOT NULL DEFAULT '[]',
    linked_task_ids_json TEXT NOT NULL DEFAULT '[]',
    thread_seen_revision INTEGER NOT NULL DEFAULT 0,
    thread_session_id TEXT REFERENCES session_control(id) ON DELETE SET NULL,
    muted INTEGER NOT NULL DEFAULT 0 CHECK(muted IN (0,1)),
    last_checked_at INTEGER NOT NULL,
    last_material_change_at INTEGER NOT NULL,
    last_notified_revision INTEGER NOT NULL DEFAULT 0,
    last_interrupt_reason TEXT,
    last_interrupt_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (owner, topic_id)
) WITHOUT ROWID;

CREATE INDEX discovery_dossiers_priority
    ON discovery_dossiers(owner, signal, priority_weight DESC, last_material_change_at DESC);
CREATE UNIQUE INDEX discovery_dossiers_thread
    ON discovery_dossiers(thread_session_id) WHERE thread_session_id IS NOT NULL;
CREATE INDEX discovery_dossiers_interrupt
    ON discovery_dossiers(owner, last_interrupt_at DESC) WHERE last_interrupt_at IS NOT NULL;

CREATE TABLE discovery_dossier_revisions (
    owner TEXT NOT NULL,
    topic_id TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(revision > 0),
    at INTEGER NOT NULL,
    signal TEXT NOT NULL CHECK(signal IN ('red','yellow','green','done')),
    title TEXT NOT NULL,
    summary_md TEXT NOT NULL,
    change_note TEXT,
    artifacts_json TEXT NOT NULL,
    choices_json TEXT NOT NULL,
    chosen_key TEXT,
    chosen_at INTEGER,
    PRIMARY KEY (owner, topic_id, revision),
    FOREIGN KEY (owner, topic_id) REFERENCES discovery_dossiers(owner, topic_id) ON DELETE CASCADE
) WITHOUT ROWID;
