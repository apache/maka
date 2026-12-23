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

ALTER TABLE model_shares ADD COLUMN token_limit INTEGER CHECK (token_limit IS NULL OR token_limit > 0);
ALTER TABLE model_shares ADD COLUMN tokens_used INTEGER NOT NULL DEFAULT 0 CHECK (tokens_used >= 0);

ALTER TABLE model_share_sources RENAME TO model_share_sources_v16;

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
    state TEXT NOT NULL CHECK (state IN ('pending', 'active', 'revoked', 'expired', 'exhausted')),
    expires_at_ms INTEGER,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    last_connected_at_ms INTEGER,
    token_limit INTEGER CHECK (token_limit IS NULL OR token_limit > 0),
    tokens_used INTEGER NOT NULL DEFAULT 0 CHECK (tokens_used >= 0),
    UNIQUE (provider_peer_id, share_id)
) STRICT, WITHOUT ROWID;


INSERT INTO model_share_sources (
    source_id, provider_peer_id, share_id, provider_root_id, provider_name, note,
    key_file, routes_json, scope_summary_json, state, expires_at_ms,
    created_at_ms, updated_at_ms, last_connected_at_ms
)
SELECT
    source_id, provider_peer_id, share_id, provider_root_id, provider_name, note,
    key_file, routes_json, scope_summary_json, state, expires_at_ms,
    created_at_ms, updated_at_ms, last_connected_at_ms
FROM model_share_sources_v16;

DROP TABLE model_share_sources_v16;
