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

CREATE TABLE model_shares (
    share_id TEXT PRIMARY KEY NOT NULL CHECK (share_id <> ''),
    secret_hash BLOB NOT NULL UNIQUE CHECK (length(secret_hash) = 32),
    scope_json TEXT NOT NULL CHECK (json_valid(scope_json)),
    note TEXT NOT NULL DEFAULT '',
    invite_expires_at_ms INTEGER NOT NULL,
    grant_expires_at_ms INTEGER,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    redeemed_at_ms INTEGER,
    consumer_peer_id TEXT,
    consumer_name TEXT NOT NULL DEFAULT '',
    last_seen_at_ms INTEGER,
    revoked_at_ms INTEGER
) STRICT, WITHOUT ROWID;

CREATE TABLE model_share_sources (
    source_id TEXT PRIMARY KEY NOT NULL CHECK (source_id <> ''),
    provider_peer_id TEXT NOT NULL CHECK (provider_peer_id <> ''),
    share_id TEXT NOT NULL CHECK (share_id <> ''),
    provider_root_id TEXT NOT NULL CHECK (provider_root_id <> ''),
    provider_name TEXT NOT NULL CHECK (provider_name <> ''),
    note TEXT NOT NULL DEFAULT '',
    key_file TEXT NOT NULL UNIQUE CHECK (key_file <> ''),
    routes_json TEXT NOT NULL CHECK (json_valid(routes_json)),
    scope_summary_json TEXT NOT NULL CHECK (json_valid(scope_summary_json)),
    state TEXT NOT NULL CHECK (state IN ('pending', 'active', 'revoked', 'expired')),
    expires_at_ms INTEGER,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    last_connected_at_ms INTEGER,
    UNIQUE (provider_peer_id, share_id)
) STRICT, WITHOUT ROWID;

