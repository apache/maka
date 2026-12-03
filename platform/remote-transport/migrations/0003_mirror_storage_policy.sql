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

CREATE TABLE mirror_storage_policy (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    retention_days INTEGER CHECK (retention_days IS NULL OR retention_days BETWEEN 1 AND 3650),
    exclude_archived INTEGER NOT NULL DEFAULT 0 CHECK (exclude_archived IN (0, 1)),
    updated_at_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE mirror_host_policy (
    root_id TEXT PRIMARY KEY,
    mirror_paused INTEGER NOT NULL DEFAULT 0 CHECK (mirror_paused IN (0, 1)),
    updated_at_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE mirror_excluded_sessions (
    root_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    title TEXT NOT NULL DEFAULT '',
    excluded_at_ms INTEGER NOT NULL,
    PRIMARY KEY (root_id, session_id)
) WITHOUT ROWID, STRICT;

CREATE TABLE mirror_pending_ops (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL CHECK (kind IN ('delete_root', 'prune_orphans', 'delete_session', 'prune_policy', 'rotate_root_cursor')),
    root_id TEXT,
    session_id TEXT,
    created_at_ms INTEGER NOT NULL
) STRICT;
