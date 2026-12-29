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

ALTER TABLE agent_room_members ADD COLUMN archived_with_room INTEGER NOT NULL DEFAULT 0;
CREATE INDEX agent_joined_room_actors_session ON agent_joined_room_actors(local_session_id);
CREATE INDEX agent_session_home_room ON session_control(id)
    WHERE json_extract(configuration,'$.homeRoom') IS NOT NULL;
