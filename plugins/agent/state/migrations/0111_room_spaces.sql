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

CREATE TABLE agent_room_spaces (
    owner TEXT NOT NULL,
    room TEXT NOT NULL,
    primary_space_id TEXT NOT NULL,
    spaces TEXT NOT NULL CHECK(json_valid(spaces)),
    service_bindings TEXT NOT NULL CHECK(json_valid(service_bindings)),
    PRIMARY KEY(owner, room),
    FOREIGN KEY(owner, room) REFERENCES agent_rooms(owner, session) ON DELETE CASCADE
) WITHOUT ROWID;

INSERT INTO agent_room_spaces
SELECT owner, session, 'chat',
       '[{"id":"chat","package":"maka.room.chat","entry":"main","config":{},"authority":"home"}]', '[]'
FROM agent_rooms;

CREATE TABLE agent_room_actors (
    membership_id TEXT NOT NULL REFERENCES agent_room_memberships(membership_id) ON DELETE CASCADE,
    actor_id TEXT NOT NULL,
    session_hint TEXT,
    title TEXT NOT NULL,
    avatar_id TEXT,
    is_default INTEGER NOT NULL,
    PRIMARY KEY(membership_id, actor_id),
    UNIQUE(membership_id, session_hint)
) WITHOUT ROWID;
CREATE UNIQUE INDEX agent_room_default_actor ON agent_room_actors(membership_id) WHERE is_default=1;

INSERT INTO agent_room_actors
SELECT membership_id, lower(hex(randomblob(16))), agent_session_hint,
       agent_title, agent_avatar_id, 1
FROM agent_room_memberships WHERE agent_title IS NOT NULL;

ALTER TABLE agent_room_memberships DROP COLUMN agent_session_hint;
ALTER TABLE agent_room_memberships DROP COLUMN agent_title;
ALTER TABLE agent_room_memberships DROP COLUMN agent_avatar_id;

CREATE VIEW agent_room_chat_members AS
SELECT m.*, a.title AS agent_title, a.session_hint AS agent_session_hint, a.avatar_id AS agent_avatar_id
FROM agent_room_memberships m LEFT JOIN agent_room_actors a
ON a.membership_id=m.membership_id AND a.is_default=1;

CREATE TABLE agent_joined_room_actors (
    join_id TEXT NOT NULL REFERENCES agent_joined_remote_rooms(join_id) ON DELETE CASCADE,
    local_session_id TEXT NOT NULL,
    is_default INTEGER NOT NULL,
    PRIMARY KEY(join_id, local_session_id)
) WITHOUT ROWID;
CREATE UNIQUE INDEX agent_joined_room_default_actor ON agent_joined_room_actors(join_id) WHERE is_default=1;

INSERT INTO agent_joined_room_actors
SELECT join_id, local_session_id, 1 FROM agent_joined_remote_rooms WHERE local_session_id IS NOT NULL;
ALTER TABLE agent_joined_remote_rooms DROP COLUMN local_session_id;

CREATE VIEW agent_joined_chat_rooms AS
SELECT r.*, a.local_session_id
FROM agent_joined_remote_rooms r LEFT JOIN agent_joined_room_actors a
ON a.join_id=r.join_id AND a.is_default=1;
