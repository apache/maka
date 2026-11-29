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

ALTER TABLE agent_queue_items RENAME TO previous_queue_items;
CREATE TABLE agent_queue_items (
 session TEXT NOT NULL, request TEXT NOT NULL, message TEXT NOT NULL,
 owner TEXT NOT NULL, position INTEGER NOT NULL, lane TEXT NOT NULL,
 target_run TEXT, state TEXT NOT NULL CHECK(state IN ('pending','cancelled','delivered','failed')),
 accepted_run TEXT, shared INTEGER NOT NULL DEFAULT 0,
 entry_json TEXT NOT NULL CHECK(json_valid(entry_json)),
 enqueued_at INTEGER NOT NULL DEFAULT 0, interrupted_run TEXT,
 on_miss TEXT CHECK(on_miss IS NULL OR json_valid(on_miss)), failure_reason TEXT,
 CHECK((state='failed')=(failure_reason IS NOT NULL)),
 PRIMARY KEY(session,request), UNIQUE(session,message)
);
INSERT INTO agent_queue_items(session,request,message,owner,position,lane,target_run,state,accepted_run,shared,entry_json,enqueued_at,interrupted_run)
SELECT session,request,message,owner,position,lane,target_run,state,accepted_run,shared,entry_json,enqueued_at,interrupted_run FROM previous_queue_items;
DROP TABLE previous_queue_items;
CREATE INDEX agent_queue_ready ON agent_queue_items(owner,state,session,position,request);
CREATE INDEX agent_queue_pending ON agent_queue_items(session,state,lane,position,request);
CREATE INDEX agent_queue_steering ON agent_queue_items(session,target_run,state,position,request);
