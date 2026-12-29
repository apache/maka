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

-- Written by Maka 0.2.2.

CREATE TABLE context_blobs ( blob_id BLOB PRIMARY KEY CHECK(length(blob_id) = 32), storage_kind TEXT NOT NULL CHECK(storage_kind IN ('inline', 'managed_file')), payload BLOB NOT NULL, size_bytes INTEGER NOT NULL CHECK(size_bytes >= 0), created_at INTEGER NOT NULL CHECK(created_at >= 0), CHECK( (storage_kind = 'inline' AND length(payload) = size_bytes) OR (storage_kind = 'managed_file' AND length(payload) BETWEEN 1 AND 512) ) )
CREATE TABLE context_refs ( ref_id TEXT PRIMARY KEY, session_id TEXT NOT NULL, owner_kind TEXT NOT NULL CHECK( owner_kind IN ('read_image_snapshot', 'tool_result_archive') ), owner_id TEXT NOT NULL, blob_id BLOB NOT NULL REFERENCES context_blobs(blob_id) ON DELETE RESTRICT, media_type TEXT NOT NULL, created_at INTEGER NOT NULL CHECK(created_at >= 0), UNIQUE(session_id, owner_kind, owner_id) )
INSERT INTO context_blobs VALUES (X'57cda64cead0869cd5f90dfebb024f4bd9a922aaea91d513de6fa3e949d88921','managed_file',X'7368613235362f35372f35376364613634636561643038363963643566393064666562623032346634626439613932326161656139316435313364653666613365393439643838393231',75,1798515443940)
INSERT INTO context_refs VALUES ('9f2e2332-1264-4f12-85d7-ba65157c1453','26464e76-acca-4c24-9925-8ec3ff87dcc1','read_image_snapshot','toolop_2b52964758cae40f019fca47cb6aacf8',X'57cda64cead0869cd5f90dfebb024f4bd9a922aaea91d513de6fa3e949d88921','image/png',1798515443940)
