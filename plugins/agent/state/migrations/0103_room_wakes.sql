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


ALTER TABLE agent_room_membership_outbox ADD COLUMN op_id TEXT;
ALTER TABLE agent_room_membership_outbox ADD COLUMN hop INTEGER;
ALTER TABLE agent_room_membership_outbox ADD COLUMN acknowledged INTEGER NOT NULL DEFAULT 0;
ALTER TABLE agent_room_membership_outbox ADD COLUMN terminal TEXT;
CREATE UNIQUE INDEX agent_room_wake_op ON agent_room_membership_outbox(membership_id,op_id) WHERE op_id IS NOT NULL;
CREATE INDEX agent_room_wake_message ON agent_room_membership_outbox(payload) WHERE kind='wake';
DROP INDEX agent_room_membership_pending;
CREATE INDEX agent_room_membership_pending ON agent_room_membership_outbox(membership_id,id)
    WHERE status='pending' AND acknowledged=0 AND terminal IS NULL;
CREATE INDEX agent_room_active_members ON agent_room_memberships(owner,room,membership_id) WHERE status='active';

CREATE TRIGGER agent_room_cancel_wake AFTER UPDATE OF deleted_at,body_json ON agent_room_messages
WHEN NEW.deleted_at IS NOT NULL OR NEW.body_json->'$.content.attachments' IS NOT OLD.body_json->'$.content.attachments'
BEGIN
    UPDATE agent_room_membership_outbox SET status='cancelled'
    WHERE kind='wake' AND payload=NEW.message AND status='pending' AND acknowledged=0
        AND membership_id IN (SELECT membership_id FROM agent_room_memberships
            WHERE owner=NEW.owner AND room=NEW.session AND status='active');
END;

CREATE INDEX agent_room_guest_lookup ON agent_joined_remote_rooms(home_root_id,room_id) WHERE state='active';

CREATE TABLE agent_room_guest_wakes (
    membership_id TEXT NOT NULL REFERENCES agent_joined_remote_rooms(membership_id) ON DELETE CASCADE,
    op_id TEXT NOT NULL,
    message TEXT,
    terminal TEXT,
    settled INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(membership_id,op_id)
) WITHOUT ROWID;
CREATE INDEX agent_room_guest_wakes_message ON agent_room_guest_wakes(message)
    WHERE settled=0 AND terminal IS NULL AND message IS NOT NULL;
CREATE INDEX agent_room_guest_ready ON agent_room_guest_wakes(membership_id,op_id,terminal)
    WHERE settled=0 AND terminal IS NOT NULL;
CREATE INDEX agent_queue_items_accepted_run ON agent_queue_items(session,accepted_run,message)
    WHERE accepted_run IS NOT NULL;

CREATE TRIGGER agent_room_guest_wake_cancelled AFTER UPDATE OF state ON agent_queue_items
WHEN NEW.state='cancelled'
BEGIN
    UPDATE agent_room_guest_wakes SET terminal='"cancelled"'
    WHERE settled=0 AND terminal IS NULL AND message=NEW.message;
END;

CREATE TRIGGER agent_room_guest_wake_terminal_upd AFTER UPDATE OF terminal ON agent_catalog_runs
WHEN NEW.terminal IS NOT NULL
BEGIN
    UPDATE agent_room_guest_wakes SET terminal=NEW.terminal
    WHERE settled=0 AND terminal IS NULL
      AND message IN (
          SELECT message FROM agent_queue_items
          WHERE session=NEW.session AND accepted_run=NEW.run AND accepted_run IS NOT NULL
      );
END;

CREATE TRIGGER agent_room_guest_wake_terminal_ins AFTER INSERT ON agent_catalog_runs
WHEN NEW.terminal IS NOT NULL
BEGIN
    UPDATE agent_room_guest_wakes SET terminal=NEW.terminal
    WHERE settled=0 AND terminal IS NULL
      AND message IN (
          SELECT message FROM agent_queue_items
          WHERE session=NEW.session AND accepted_run=NEW.run AND accepted_run IS NOT NULL
      );
END;

CREATE TRIGGER agent_room_guest_wake_accepted AFTER UPDATE OF accepted_run ON agent_queue_items
WHEN NEW.accepted_run IS NOT NULL
BEGIN
    UPDATE agent_room_guest_wakes
    SET terminal=(
        SELECT terminal FROM agent_catalog_runs
        WHERE run=NEW.accepted_run AND terminal IS NOT NULL
    )
    WHERE settled=0 AND terminal IS NULL AND message=NEW.message
      AND EXISTS (
          SELECT 1 FROM agent_catalog_runs
          WHERE run=NEW.accepted_run AND terminal IS NOT NULL
      );
END;

CREATE TABLE agent_room_reply_landmarks (
    session TEXT NOT NULL REFERENCES session_control(id) ON DELETE CASCADE,
    turn TEXT NOT NULL,
    room TEXT NOT NULL,
    message TEXT NOT NULL,
    label TEXT NOT NULL,
    PRIMARY KEY(session,turn)
) WITHOUT ROWID;
