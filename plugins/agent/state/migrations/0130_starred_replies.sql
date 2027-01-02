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

CREATE TABLE agent_starred_replies (
    id INTEGER PRIMARY KEY,
    session TEXT NOT NULL REFERENCES session_control(id) ON DELETE CASCADE,
    position TEXT NOT NULL CHECK(json_valid(position)),
    history_order TEXT NOT NULL CHECK(json_valid(history_order)),
    turn_id TEXT,
    imported_turn INTEGER,
    label TEXT NOT NULL,
    CHECK (turn_id IS NOT NULL OR imported_turn IS NOT NULL),
    UNIQUE (session, position)
);
CREATE INDEX agent_starred_replies_session ON agent_starred_replies(session, id);
