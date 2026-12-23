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

CREATE VIRTUAL TABLE agent_recall_word_terms USING fts5(
    words, content='', contentless_delete=1, detail=none,
    tokenize="ascii tokenchars '_'"
);
CREATE VIRTUAL TABLE agent_recall_conv_grams USING fts5(
    grams, content='', contentless_delete=1, detail=none, tokenize='ascii'
);

CREATE TABLE agent_recall_meta (
    id INTEGER PRIMARY KEY,
    ns_id INTEGER NOT NULL,
    turn_seq INTEGER NOT NULL,
    at INTEGER NOT NULL,
    flags INTEGER NOT NULL,
    block_id INTEGER,
    block_slot INTEGER
);

CREATE TRIGGER agent_recall_message_delete AFTER DELETE ON agent_recall_messages BEGIN
    DELETE FROM agent_recall_meta WHERE id=OLD.id;
END;
CREATE TRIGGER agent_recall_meta_delete AFTER DELETE ON agent_recall_meta BEGIN
    DELETE FROM agent_recall_word_terms WHERE rowid=OLD.id;
    DELETE FROM agent_recall_conv_grams WHERE rowid=OLD.id;
END;
CREATE TRIGGER agent_recall_move AFTER UPDATE OF block_id, block_slot ON agent_recall_messages BEGIN
    UPDATE agent_recall_meta SET block_id=NEW.block_id,block_slot=NEW.block_slot WHERE id=NEW.id;
END;

CREATE TABLE agent_recall_backfill (
    block_cursor INTEGER NOT NULL,
    last_block INTEGER NOT NULL,
    loose_cursor INTEGER NOT NULL,
    last_message INTEGER NOT NULL
);
INSERT INTO agent_recall_backfill
SELECT 0, COALESCE((SELECT MAX(id) FROM agent_recall_blocks),0), 0,
       (SELECT MAX(id) FROM agent_recall_messages)
WHERE EXISTS(SELECT 1 FROM agent_recall_messages);
