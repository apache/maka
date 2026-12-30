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

ALTER TABLE agent_rooms ADD COLUMN default_responder TEXT;

CREATE TRIGGER agent_room_default_responder_update AFTER UPDATE OF default_responder ON agent_rooms
WHEN OLD.default_responder IS NOT NEW.default_responder BEGIN
    UPDATE agent_rooms SET revision = revision + 1 WHERE owner = NEW.owner AND session = NEW.session;
    UPDATE agent_catalog_revision SET revision = revision + 1 WHERE singleton = 1;
END;

CREATE TRIGGER agent_room_member_delete_default_responder AFTER DELETE ON agent_room_members BEGIN
    UPDATE agent_rooms
    SET default_responder = NULL
    WHERE owner = OLD.owner
      AND session = OLD.session
      AND default_responder = OLD.member_session;
END;

CREATE TRIGGER agent_room_remote_member_delete_default_responder AFTER DELETE ON agent_room_remote_members BEGIN
    UPDATE agent_rooms
    SET default_responder = NULL
    WHERE owner = OLD.owner
      AND session = OLD.session
      AND default_responder = 'maka://root/' || OLD.member_root || '/session/' || OLD.member_session;
END;

CREATE TRIGGER agent_room_session_archive_default_responder AFTER UPDATE OF archived ON session_control
WHEN NEW.archived = 1 BEGIN
    UPDATE agent_rooms
    SET default_responder = NULL
    WHERE (owner, session) IN (
        SELECT owner, session FROM agent_room_members WHERE member_session = NEW.id
    )
      AND default_responder = NEW.id;
END;

CREATE TRIGGER agent_room_session_retire_default_responder AFTER INSERT ON session_retirements
WHEN NEW.remove_session = 1 BEGIN
    UPDATE agent_rooms
    SET default_responder = NULL
    WHERE (owner, session) IN (
        SELECT owner, session FROM agent_room_members WHERE member_session = NEW.session_id
    )
      AND default_responder = NEW.session_id;
END;

CREATE TRIGGER agent_room_membership_inactive_default_responder AFTER UPDATE OF status ON agent_room_memberships
WHEN NEW.status <> 'active' BEGIN
    UPDATE agent_rooms
    SET default_responder = NULL
    WHERE owner = NEW.owner
      AND session = NEW.room
      AND default_responder = 'guest_agent_' || NEW.membership_id;
END;

CREATE TRIGGER agent_room_membership_delete_default_responder AFTER DELETE ON agent_room_memberships BEGIN
    UPDATE agent_rooms
    SET default_responder = NULL
    WHERE owner = OLD.owner
      AND session = OLD.room
      AND default_responder = 'guest_agent_' || OLD.membership_id;
END;

CREATE TRIGGER agent_room_actor_delete_default_responder AFTER DELETE ON agent_room_actors
WHEN OLD.is_default = 1 BEGIN
    UPDATE agent_rooms
    SET default_responder = NULL
    WHERE (owner, session) IN (
        SELECT owner, room FROM agent_room_memberships WHERE membership_id = OLD.membership_id
    )
      AND default_responder = 'guest_agent_' || OLD.membership_id;
END;
