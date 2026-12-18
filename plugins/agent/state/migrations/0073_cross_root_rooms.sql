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

CREATE TABLE agent_cross_root_inbox (
    source_root TEXT NOT NULL,
    op_id TEXT NOT NULL,
    digest TEXT NOT NULL,
    receipt_json TEXT NOT NULL CHECK(json_valid(receipt_json)),
    input_json TEXT CHECK(json_valid(input_json)),
    PRIMARY KEY(source_root, op_id)
) WITHOUT ROWID;

CREATE TABLE agent_cross_root_outbox (
    owner TEXT NOT NULL,
    op_id TEXT NOT NULL,
    room TEXT,
    request_json TEXT NOT NULL CHECK(json_valid(request_json)),
    next_attempt INTEGER DEFAULT 0,
    receipt_json TEXT CHECK(json_valid(receipt_json)),
    PRIMARY KEY(owner, op_id),
    FOREIGN KEY(owner, room) REFERENCES agent_rooms(owner, session) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE INDEX agent_cross_root_outbox_ready
    ON agent_cross_root_outbox(owner, next_attempt, op_id) WHERE next_attempt IS NOT NULL;
CREATE INDEX agent_cross_root_outbox_room ON agent_cross_root_outbox(owner, room) WHERE room IS NOT NULL;

CREATE TABLE agent_cross_root_watches (
    owner TEXT NOT NULL,
    session TEXT NOT NULL REFERENCES session_control(id) ON DELETE CASCADE,
    message TEXT NOT NULL,
    route_json TEXT NOT NULL CHECK(json_valid(route_json)),
    PRIMARY KEY(owner, session, message)
) WITHOUT ROWID;
CREATE INDEX agent_cross_root_watches_session ON agent_cross_root_watches(session);

CREATE TABLE agent_room_remote_members (
    owner TEXT NOT NULL,
    session TEXT NOT NULL,
    member_root TEXT NOT NULL,
    member_session TEXT NOT NULL,
    added_at INTEGER NOT NULL,
    PRIMARY KEY(owner, session, member_root, member_session),
    FOREIGN KEY(owner, session) REFERENCES agent_rooms(owner, session) ON DELETE CASCADE
) WITHOUT ROWID;
