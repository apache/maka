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

CREATE TABLE content_packs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    logical_bytes INTEGER NOT NULL CHECK(logical_bytes > 0),
    payload BLOB NOT NULL,
    owned_by_apps INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE content_pack_state (
    singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
    cursor_id INTEGER NOT NULL DEFAULT 0,
    ops_cursor_rowid INTEGER NOT NULL DEFAULT 0,
    intents_cursor INTEGER NOT NULL DEFAULT 0,
    repack_cursor_pack_id INTEGER NOT NULL DEFAULT 0
);
INSERT OR IGNORE INTO content_pack_state(singleton, cursor_id, ops_cursor_rowid, intents_cursor, repack_cursor_pack_id) VALUES (1, 0, 0, 0, 0);

ALTER TABLE contents ADD COLUMN pack_id INTEGER REFERENCES content_packs(id);
CREATE INDEX contents_pack_id ON contents(pack_id) WHERE pack_id IS NOT NULL;

DROP TRIGGER content_encoding_valid;
CREATE TRIGGER content_encoding_valid BEFORE INSERT ON contents
WHEN COALESCE(
    (NEW.encoding = 0 AND NEW.logical_bytes IS NULL AND NEW.pack_id IS NULL)
    OR (NEW.encoding IN (1, 2, 3) AND NEW.logical_bytes IS NOT NULL AND NEW.logical_bytes >= 0 AND NEW.pack_id IS NULL)
    OR (NEW.encoding = 4 AND NEW.logical_bytes IS NOT NULL AND NEW.logical_bytes >= 0 AND NEW.pack_id IS NOT NULL AND length(NEW.payload) = 20),
    0
) = 0
BEGIN
    SELECT RAISE(ABORT, 'invalid content encoding');
END;

DROP TRIGGER content_immutable;
CREATE TRIGGER content_immutable BEFORE UPDATE ON contents
WHEN COALESCE(
    (
        OLD.encoding = 0
        AND OLD.logical_bytes IS NULL
        AND OLD.pack_id IS NULL
        AND NEW.id = OLD.id
        AND NEW.content_sha256 = OLD.content_sha256
        AND NEW.logical_bytes = length(OLD.payload)
        AND NEW.pack_id IS NULL
        AND length(NEW.payload) < length(OLD.payload)
        AND CASE
            WHEN NEW.encoding IN (1, 3) THEN maka_content_bytes(NEW.payload, NEW.encoding) = OLD.payload
            WHEN NEW.encoding = 2 THEN length(OLD.payload) > 65536
            ELSE 0
        END
    )
    OR (
        OLD.encoding IN (0, 1, 2, 3)
        AND OLD.pack_id IS NULL
        AND NEW.id = OLD.id
        AND NEW.content_sha256 = OLD.content_sha256
        AND NEW.encoding = 4
        AND NEW.pack_id IS NOT NULL
        AND length(NEW.payload) = 20
        AND NEW.logical_bytes = COALESCE(OLD.logical_bytes, length(OLD.payload))
        AND EXISTS(SELECT 1 FROM content_packs p WHERE p.id = NEW.pack_id)
    )
    OR (
        OLD.encoding = 4
        AND OLD.pack_id IS NOT NULL
        AND NEW.id = OLD.id
        AND NEW.content_sha256 = OLD.content_sha256
        AND NEW.encoding = 4
        AND NEW.pack_id IS NOT NULL
        AND NEW.pack_id != OLD.pack_id
        AND length(NEW.payload) = 20
        AND NEW.logical_bytes = OLD.logical_bytes
        AND EXISTS(SELECT 1 FROM content_packs p WHERE p.id = NEW.pack_id)
    ),
    0
) = 0
BEGIN
    SELECT RAISE(ABORT, 'content is immutable');
END;
