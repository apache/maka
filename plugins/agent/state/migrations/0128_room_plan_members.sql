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

-- A plan that opens a new conversation for every check takes one seat in a Room, held by the
-- latest check that is not archived.
ALTER TABLE agent_room_members ADD COLUMN plan_id TEXT;

UPDATE agent_room_members SET plan_id = (
    SELECT s.configuration ->> '$.scheduleId' FROM session_control s WHERE s.id = member_session);

DELETE FROM agent_room_members
WHERE plan_id IS NOT NULL AND EXISTS (
    SELECT 1 FROM session_retirements d WHERE d.session_id = member_session AND d.remove_session = 1);

CREATE TEMP TABLE room_plan_seats AS
SELECT owner, session, plan_id, seat, added_at, display_name, avatar_id
FROM (
    SELECT m.owner, m.session, m.plan_id, m.member_session AS seat,
           row_number() OVER (plan ORDER BY s.archived, s.created_at DESC, m.member_session DESC) AS place,
           min(m.added_at) OVER plan AS added_at,
           first_value(m.display_name) OVER (
               plan ORDER BY m.display_name IS NULL, s.created_at DESC, m.member_session DESC) AS display_name,
           first_value(m.avatar_id) OVER (
               plan ORDER BY m.avatar_id IS NULL, s.created_at DESC, m.member_session DESC) AS avatar_id
    FROM agent_room_members m JOIN session_control s ON s.id = m.member_session
    WHERE m.plan_id IS NOT NULL
    WINDOW plan AS (PARTITION BY m.owner, m.session, m.plan_id)
)
WHERE place = 1;
CREATE UNIQUE INDEX temp.room_plan_seats_plan ON room_plan_seats(owner, session, plan_id);

-- The Room's default responder follows the seat; deleting its old row would clear it.
UPDATE agent_rooms SET default_responder = p.seat
FROM agent_room_members m
JOIN room_plan_seats p ON p.owner = m.owner AND p.session = m.session AND p.plan_id = m.plan_id
WHERE agent_rooms.owner = m.owner AND agent_rooms.session = m.session
  AND agent_rooms.default_responder = m.member_session
  AND m.member_session <> p.seat;

DELETE FROM agent_room_members
WHERE plan_id IS NOT NULL
  AND EXISTS (
    SELECT 1 FROM room_plan_seats p
    WHERE p.owner = agent_room_members.owner AND p.session = agent_room_members.session
      AND p.plan_id = agent_room_members.plan_id AND p.seat <> agent_room_members.member_session);

UPDATE agent_room_members
SET added_at = p.added_at, display_name = p.display_name, avatar_id = p.avatar_id
FROM room_plan_seats p
WHERE agent_room_members.owner = p.owner AND agent_room_members.session = p.session
  AND agent_room_members.plan_id = p.plan_id;

DROP TABLE room_plan_seats;

CREATE UNIQUE INDEX agent_room_members_plan ON agent_room_members(owner, session, plan_id)
    WHERE plan_id IS NOT NULL;
