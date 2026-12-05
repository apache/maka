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

-- Compact (id -> length(payload)) projection for storage accounting scans.
-- Kept in a separate table rather than an index/generated column on `contents`
-- because SQLite's incremental BLOB writer (`sqlite3_blob_open`, used for
-- streaming `>64 KiB` puts and v63 seekable recompression) rejects indexed
-- columns and tables with generated columns. Triggers keep this table
-- synchronized atomically across INSERT, DELETE, zeroblob allocation, and
-- background recompression.
CREATE TABLE IF NOT EXISTS content_payload_sizes (
    id INTEGER PRIMARY KEY,
    payload_bytes INTEGER NOT NULL CHECK(payload_bytes >= 0)
);

INSERT OR REPLACE INTO content_payload_sizes(id, payload_bytes)
SELECT id, length(payload) FROM contents;

CREATE TRIGGER IF NOT EXISTS content_payload_sizes_insert
AFTER INSERT ON contents
BEGIN
    INSERT OR REPLACE INTO content_payload_sizes(id, payload_bytes)
    VALUES (NEW.id, length(NEW.payload));
END;

CREATE TRIGGER IF NOT EXISTS content_payload_sizes_update
AFTER UPDATE OF payload ON contents
BEGIN
    INSERT OR REPLACE INTO content_payload_sizes(id, payload_bytes)
    VALUES (NEW.id, length(NEW.payload));
END;

CREATE TRIGGER IF NOT EXISTS content_payload_sizes_delete
AFTER DELETE ON contents
BEGIN
    DELETE FROM content_payload_sizes WHERE id = OLD.id;
END;
