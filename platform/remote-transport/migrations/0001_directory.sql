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

CREATE TABLE meta (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    directory_revision INTEGER NOT NULL DEFAULT 0 CHECK (typeof(directory_revision) = 'integer'),
    admin_token_hash BLOB NOT NULL
) STRICT;

CREATE TABLE join_tokens (
    token_hash BLOB PRIMARY KEY,
    role TEXT NOT NULL CHECK (role IN ('host', 'device', 'any')),
    label TEXT,
    expires_at_ms INTEGER NOT NULL,
    max_uses INTEGER NOT NULL CHECK (max_uses > 0),
    used_count INTEGER NOT NULL DEFAULT 0 CHECK (used_count BETWEEN 0 AND max_uses),
    created_at_ms INTEGER NOT NULL,
    control INTEGER NOT NULL CHECK (control IN (0, 1))
) STRICT;

CREATE TABLE hosts (
    root_id TEXT PRIMARY KEY,
    peer_id TEXT NOT NULL UNIQUE,
    token_hash BLOB NOT NULL UNIQUE,
    display_name TEXT NOT NULL,
    relay_urls_json TEXT NOT NULL,
    capabilities_json TEXT NOT NULL,
    last_heartbeat_at_ms INTEGER,
    joined_at_ms INTEGER NOT NULL,
    revoked_at_ms INTEGER,
    revision INTEGER NOT NULL
) STRICT;

CREATE TABLE devices (
    peer_id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('device', 'control')),
    token_hash BLOB NOT NULL UNIQUE,
    joined_at_ms INTEGER NOT NULL,
    revoked_at_ms INTEGER,
    revision INTEGER NOT NULL
) STRICT;

CREATE INDEX devices_revision ON devices (revision);

CREATE INDEX hosts_active_revision ON hosts (revision) WHERE revoked_at_ms IS NULL;
CREATE INDEX hosts_revoked_revision ON hosts (revision) WHERE revoked_at_ms IS NOT NULL;
