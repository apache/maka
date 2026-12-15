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

CREATE TABLE channel_accounts (
    id TEXT PRIMARY KEY,
    deployment TEXT NOT NULL,
    installation TEXT NOT NULL CHECK(json_valid(installation)),
    provider_package TEXT NOT NULL CHECK(length(provider_package) > 0),
    revision INTEGER NOT NULL CHECK(revision > 0),
    generation INTEGER NOT NULL CHECK(generation > 0),
    channel_kind TEXT NOT NULL CHECK(length(channel_kind) > 0),
    enabled INTEGER NOT NULL CHECK(enabled IN (0, 1)),
    config TEXT NOT NULL CHECK(json_valid(config)),
    deleted INTEGER NOT NULL DEFAULT 0 CHECK(deleted IN (0, 1)),
    status TEXT NOT NULL DEFAULT 'stopped',
    status_detail TEXT,
    updated_at INTEGER NOT NULL CHECK(updated_at >= 0)
) STRICT;
CREATE INDEX channel_accounts_installation
    ON channel_accounts(deployment, installation, deleted, enabled);
CREATE INDEX channel_accounts_provider
    ON channel_accounts(deployment, provider_package, deleted, enabled);
CREATE INDEX channel_accounts_kind
    ON channel_accounts(deployment, channel_kind, deleted, enabled);

CREATE TABLE channel_pairings (
    account_id TEXT NOT NULL REFERENCES channel_accounts(id),
    conversation_id TEXT NOT NULL,
    sender_id TEXT NOT NULL,
    decision TEXT NOT NULL CHECK(decision IN ('pending', 'approved', 'denied')),
    generation INTEGER NOT NULL CHECK(generation > 0),
    reply_delivered INTEGER NOT NULL DEFAULT 0
        CHECK(reply_delivered IN (0, 1) AND (reply_delivered = 0 OR decision = 'approved')),
    updated_at INTEGER NOT NULL CHECK(updated_at >= 0),
    PRIMARY KEY(account_id, conversation_id, sender_id)
) STRICT;
CREATE INDEX channel_pairings_account_decision
    ON channel_pairings(account_id, decision, updated_at);

CREATE TABLE channel_inbox (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id TEXT NOT NULL REFERENCES channel_accounts(id),
    generation INTEGER NOT NULL CHECK(generation > 0),
    conversation_id TEXT NOT NULL,
    sender_id TEXT NOT NULL,
    external_message_id TEXT NOT NULL,
    text TEXT NOT NULL,
    reply_target TEXT NOT NULL CHECK(json_valid(reply_target)),
    operation_id TEXT NOT NULL UNIQUE,
    session_id TEXT,
    agent_message_id TEXT,
    outbox_cursor INTEGER NOT NULL DEFAULT 0 CHECK(outbox_cursor >= 0),
    status TEXT NOT NULL DEFAULT 'queued'
        CHECK(status IN ('queued', 'dispatched', 'completed', 'failed', 'rejected')),
    feedback_stage TEXT NOT NULL DEFAULT 'accepted'
        CHECK(feedback_stage IN ('accepted', 'typing', 'completed', 'failed')),
    feedback_acked INTEGER NOT NULL DEFAULT 0 CHECK(feedback_acked IN (0, 1)),
    updated_at INTEGER NOT NULL CHECK(updated_at >= 0),
    UNIQUE(account_id, external_message_id),
    CHECK(agent_message_id IS NULL OR session_id IS NOT NULL)
) STRICT;
CREATE INDEX channel_inbox_active
    ON channel_inbox(account_id, sequence)
    WHERE status IN ('queued', 'dispatched');
CREATE INDEX channel_inbox_feedback_unacked
    ON channel_inbox(account_id, sequence)
    WHERE feedback_acked = 0;
CREATE INDEX channel_inbox_terminal
    ON channel_inbox(account_id, sequence)
    WHERE status IN ('completed', 'failed', 'rejected');

CREATE TABLE channel_outbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id TEXT NOT NULL REFERENCES channel_accounts(id),
    generation INTEGER NOT NULL CHECK(generation > 0),
    inbox_sequence INTEGER NOT NULL REFERENCES channel_inbox(sequence),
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
    UNIQUE(account_id, inbox_sequence, bot_outbox_sequence, chunk_index)
) STRICT;
CREATE INDEX channel_outbox_pending
    ON channel_outbox(account_id, next_attempt_at, id)
    WHERE status = 'pending';
CREATE INDEX channel_outbox_terminal
    ON channel_outbox(account_id, id)
    WHERE status IN ('delivered', 'failed_terminal');
CREATE INDEX channel_outbox_inbox
    ON channel_outbox(inbox_sequence);
