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

-- Store pack-eligible unpacked payloads in `loose_contents` so `apply_pack`
-- deletes packed rows from `loose_contents` (allowing SQLite native B-tree page
-- merges and `PRAGMA incremental_vacuum`) instead of shrinking rows in place on
-- `contents` and leaving unmergeable leaf-page slack.
CREATE TABLE loose_contents (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    payload BLOB NOT NULL,
    inner_encoding INTEGER NOT NULL CHECK(inner_encoding IN (0, 1, 2, 3))
);

ALTER TABLE contents ADD COLUMN loose_id INTEGER REFERENCES loose_contents(id);
CREATE INDEX contents_loose_id ON contents(loose_id) WHERE loose_id IS NOT NULL;

DROP TRIGGER content_encoding_valid;
CREATE TRIGGER content_encoding_valid BEFORE INSERT ON contents
WHEN COALESCE(
    (NEW.encoding = 0 AND NEW.logical_bytes IS NULL AND NEW.pack_id IS NULL AND NEW.loose_id IS NULL)
    OR (NEW.encoding IN (1, 2, 3) AND NEW.logical_bytes IS NOT NULL AND NEW.logical_bytes >= 0 AND NEW.pack_id IS NULL AND NEW.loose_id IS NULL)
    OR (NEW.encoding = 4 AND NEW.logical_bytes IS NOT NULL AND NEW.logical_bytes >= 0 AND NEW.pack_id IS NOT NULL AND NEW.loose_id IS NULL AND length(NEW.payload) = 20)
    OR (NEW.encoding = 5 AND NEW.logical_bytes IS NOT NULL AND NEW.logical_bytes >= 0 AND NEW.pack_id IS NULL AND NEW.loose_id IS NOT NULL AND length(NEW.payload) = 8),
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
        AND OLD.loose_id IS NULL
        AND NEW.id = OLD.id
        AND NEW.content_sha256 = OLD.content_sha256
        AND NEW.logical_bytes = length(OLD.payload)
        AND NEW.pack_id IS NULL
        AND NEW.loose_id IS NULL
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
        AND OLD.loose_id IS NULL
        AND NEW.id = OLD.id
        AND NEW.content_sha256 = OLD.content_sha256
        AND NEW.encoding = 4
        AND NEW.pack_id IS NOT NULL
        AND NEW.loose_id IS NULL
        AND length(NEW.payload) = 20
        AND NEW.logical_bytes = COALESCE(OLD.logical_bytes, length(OLD.payload))
        AND EXISTS(SELECT 1 FROM content_packs p WHERE p.id = NEW.pack_id)
    )
    OR (
        OLD.encoding = 5
        AND OLD.pack_id IS NULL
        AND OLD.loose_id IS NOT NULL
        AND NEW.id = OLD.id
        AND NEW.content_sha256 = OLD.content_sha256
        AND NEW.encoding = 4
        AND NEW.pack_id IS NOT NULL
        AND NEW.loose_id IS NULL
        AND length(NEW.payload) = 20
        AND NEW.logical_bytes = OLD.logical_bytes
        AND EXISTS(SELECT 1 FROM content_packs p WHERE p.id = NEW.pack_id)
    )
    OR (
        OLD.encoding = 4
        AND OLD.pack_id IS NOT NULL
        AND OLD.loose_id IS NULL
        AND NEW.id = OLD.id
        AND NEW.content_sha256 = OLD.content_sha256
        AND NEW.encoding = 4
        AND NEW.pack_id IS NOT NULL
        AND NEW.pack_id != OLD.pack_id
        AND NEW.loose_id IS NULL
        AND length(NEW.payload) = 20
        AND NEW.logical_bytes = OLD.logical_bytes
        AND EXISTS(SELECT 1 FROM content_packs p WHERE p.id = NEW.pack_id)
    ),
    0
) = 0
BEGIN
    SELECT RAISE(ABORT, 'content is immutable');
END;

CREATE TRIGGER loose_contents_immutable BEFORE UPDATE ON loose_contents
BEGIN
    SELECT RAISE(ABORT, 'loose content is immutable');
END;

CREATE TRIGGER contents_delete_loose AFTER DELETE ON contents
WHEN OLD.loose_id IS NOT NULL
BEGIN
    DELETE FROM loose_contents WHERE id = OLD.loose_id;
END;

CREATE TRIGGER contents_pack_delete_loose AFTER UPDATE OF loose_id ON contents
WHEN OLD.loose_id IS NOT NULL AND NEW.loose_id IS NULL
BEGIN
    DELETE FROM loose_contents WHERE id = OLD.loose_id;
END;

DROP TRIGGER IF EXISTS content_payload_sizes_insert;
CREATE TRIGGER content_payload_sizes_insert
AFTER INSERT ON contents
BEGIN
    INSERT OR REPLACE INTO content_payload_sizes(id, payload_bytes)
    VALUES (
        NEW.id,
        CASE
            WHEN NEW.encoding = 5 AND NEW.loose_id IS NOT NULL
            THEN COALESCE((SELECT length(l.payload) FROM loose_contents l WHERE l.id = NEW.loose_id), length(NEW.payload))
            ELSE length(NEW.payload)
        END
    );
END;
