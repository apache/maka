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

ALTER TABLE channel_pairings
    ADD COLUMN reply_target TEXT CHECK(reply_target IS NULL OR json_valid(reply_target));
ALTER TABLE channel_pairings
    ADD COLUMN proactive_session_id TEXT
        CHECK(proactive_session_id IS NULL OR length(proactive_session_id) > 0);
ALTER TABLE channel_pairings
    ADD COLUMN proactive_outbox_cursor INTEGER
        CHECK(proactive_outbox_cursor IS NULL OR proactive_outbox_cursor >= 0);

UPDATE channel_pairings
SET reply_target = COALESCE(
    (SELECT o.reply_target
     FROM channel_outbox o
     WHERE o.account_id = channel_pairings.account_id
       AND o.conversation_id = channel_pairings.conversation_id
       AND o.sender_id = channel_pairings.sender_id
     ORDER BY o.updated_at DESC, o.id DESC
     LIMIT 1),
    (SELECT i.reply_target
     FROM channel_inbox i
     WHERE i.account_id = channel_pairings.account_id
       AND i.conversation_id = channel_pairings.conversation_id
       AND i.sender_id = channel_pairings.sender_id
       AND i.status IN ('queued', 'dispatched', 'completed')
       AND i.feedback_acked = 0
     ORDER BY i.sequence DESC
     LIMIT 1)
)
WHERE decision = 'approved';

ALTER TABLE channel_inbox
    ADD COLUMN turn_id TEXT CHECK(turn_id IS NULL OR length(turn_id) > 0);
CREATE INDEX channel_inbox_turn
    ON channel_inbox(session_id, turn_id)
    WHERE turn_id IS NOT NULL;

ALTER TABLE channel_outbox RENAME TO channel_outbox_previous;

CREATE TABLE channel_outbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id TEXT NOT NULL REFERENCES channel_accounts(id),
    generation INTEGER NOT NULL CHECK(generation > 0),
    inbox_sequence INTEGER REFERENCES channel_inbox(sequence),
    bot_session_id TEXT CHECK(bot_session_id IS NULL OR length(bot_session_id) > 0),
    bot_outbox_sequence INTEGER NOT NULL CHECK(bot_outbox_sequence > 0),
    chunk_index INTEGER NOT NULL DEFAULT 0 CHECK(chunk_index >= 0),
    conversation_id TEXT NOT NULL,
    sender_id TEXT NOT NULL,
    reply_target TEXT NOT NULL CHECK(json_valid(reply_target)),
    text TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK(status IN ('pending', 'delivered', 'failed_terminal')),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts >= 0),
    next_attempt_at INTEGER NOT NULL DEFAULT 0 CHECK(next_attempt_at >= 0),
    last_error TEXT,
    updated_at INTEGER NOT NULL CHECK(updated_at >= 0),
    CHECK(
        (inbox_sequence IS NOT NULL AND bot_session_id IS NULL)
        OR (inbox_sequence IS NULL AND bot_session_id IS NOT NULL)
    ),
    UNIQUE(account_id, inbox_sequence, bot_outbox_sequence, chunk_index)
) STRICT;

INSERT INTO channel_outbox(
    id, account_id, generation, inbox_sequence, bot_session_id, bot_outbox_sequence,
    chunk_index, conversation_id, sender_id, reply_target, text, status,
    attempts, next_attempt_at, last_error, updated_at
)
SELECT
    id, account_id, generation, inbox_sequence, NULL, bot_outbox_sequence,
    chunk_index, conversation_id, sender_id, reply_target, text, status,
    attempts, next_attempt_at, last_error, updated_at
FROM channel_outbox_previous;

DROP TABLE channel_outbox_previous;

CREATE INDEX channel_outbox_pending
    ON channel_outbox(account_id, next_attempt_at, id)
    WHERE status = 'pending';
CREATE INDEX channel_outbox_terminal
    ON channel_outbox(account_id, id)
    WHERE status IN ('delivered', 'failed_terminal');
CREATE INDEX channel_outbox_inbox
    ON channel_outbox(inbox_sequence);
CREATE UNIQUE INDEX channel_outbox_proactive_unique
    ON channel_outbox(
        account_id,
        conversation_id,
        sender_id,
        bot_session_id,
        bot_outbox_sequence,
        chunk_index
    )
    WHERE inbox_sequence IS NULL;
