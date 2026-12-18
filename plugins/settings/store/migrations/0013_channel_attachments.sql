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

ALTER TABLE channel_inbox
    ADD COLUMN attachments_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(attachments_json));

ALTER TABLE channel_outbox
    ADD COLUMN attachments_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(attachments_json));

CREATE TABLE channel_media (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES channel_accounts(id),
    generation INTEGER NOT NULL CHECK(generation > 0),
    direction TEXT NOT NULL CHECK(direction IN ('inbound', 'outbound')),
    name TEXT NOT NULL CHECK(length(name) > 0),
    mime_type TEXT NOT NULL CHECK(length(mime_type) > 0),
    bytes INTEGER NOT NULL CHECK(bytes >= 0),
    kind TEXT NOT NULL CHECK(kind IN ('image', 'audio', 'video', 'file')),
    created_at INTEGER NOT NULL CHECK(created_at >= 0)
) STRICT;

CREATE INDEX channel_media_account_idx ON channel_media(account_id, generation, created_at);
