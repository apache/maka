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


CREATE TABLE agent_room_invites (
    invite_id TEXT PRIMARY KEY,
    owner TEXT NOT NULL,
    room TEXT NOT NULL,
    secret_hash BLOB NOT NULL CHECK(length(secret_hash)=32),
    label TEXT NOT NULL,
    mode TEXT NOT NULL CHECK(mode IN ('collaborate','chat_only')),
    max_uses INTEGER NOT NULL CHECK(max_uses>0),
    uses INTEGER NOT NULL DEFAULT 0 CHECK(uses BETWEEN 0 AND max_uses),
    expires_at INTEGER NOT NULL,
    revoked_at INTEGER,
    created_at INTEGER NOT NULL,
    FOREIGN KEY(owner,room) REFERENCES agent_rooms(owner,session) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE INDEX agent_room_invites_room ON agent_room_invites(owner,room);

CREATE TABLE agent_room_memberships (
    membership_id TEXT PRIMARY KEY,
    owner TEXT NOT NULL,
    room TEXT NOT NULL,
    peer_id TEXT NOT NULL,
    join_id TEXT NOT NULL,
    invite_id TEXT NOT NULL REFERENCES agent_room_invites(invite_id) ON DELETE CASCADE,
    guest_root_hint TEXT,
    human_display_name TEXT NOT NULL,
    agent_session_hint TEXT,
    agent_title TEXT,
    mode TEXT NOT NULL CHECK(mode IN ('collaborate','chat_only')),
    status TEXT NOT NULL CHECK(status IN ('active','revoked')),
    created_at INTEGER NOT NULL,
    revoked_at INTEGER,
    UNIQUE(owner,room,peer_id,join_id)
) WITHOUT ROWID;
CREATE INDEX agent_room_memberships_invite ON agent_room_memberships(invite_id);

CREATE TABLE agent_room_membership_outbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    membership_id TEXT NOT NULL REFERENCES agent_room_memberships(membership_id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK(kind IN ('title','revoked','wake')),
    payload TEXT,
    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','cancelled'))
);
CREATE INDEX agent_room_membership_pending ON agent_room_membership_outbox(membership_id,status,id);

CREATE TRIGGER agent_room_renamed AFTER UPDATE OF configuration ON session_control
WHEN NEW.configuration->>'title' IS NOT OLD.configuration->>'title'
    AND EXISTS(SELECT 1 FROM agent_rooms WHERE session=NEW.id)
BEGIN
    UPDATE agent_rooms SET revision=revision+1 WHERE session=NEW.id;
    INSERT INTO agent_room_membership_outbox(membership_id,kind,payload)
    SELECT m.membership_id,'title',coalesce(NEW.configuration->>'title','')
    FROM agent_rooms r JOIN agent_room_memberships m ON m.owner=r.owner AND m.room=r.session
    WHERE r.session=NEW.id AND m.status='active';
END;

CREATE TABLE agent_room_guest_identities (
    home_peer_id TEXT NOT NULL,
    home_root_id TEXT NOT NULL,
    key_file TEXT NOT NULL,
    PRIMARY KEY(home_peer_id,home_root_id)
) WITHOUT ROWID;

CREATE TABLE agent_joined_remote_rooms (
    membership_id TEXT UNIQUE,
    join_id TEXT PRIMARY KEY,
    invite_id TEXT NOT NULL,
    home_root_id TEXT NOT NULL,
    home_peer_id TEXT NOT NULL,
    room_id TEXT NOT NULL,
    room_title TEXT NOT NULL,
    home_name TEXT NOT NULL,
    mode TEXT NOT NULL CHECK(mode IN ('collaborate','chat_only')),
    routes_json TEXT NOT NULL CHECK(json_valid(routes_json)),
    local_session_id TEXT,
    human_display_name TEXT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('pending','active','leaving','revoked')),
    last_read_through INTEGER NOT NULL DEFAULT 0,
    draft_json TEXT CHECK(json_valid(draft_json)),
    joined_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) WITHOUT ROWID;
CREATE UNIQUE INDEX agent_joined_remote_current ON agent_joined_remote_rooms(home_peer_id,home_root_id,room_id)
    WHERE state!='revoked';
