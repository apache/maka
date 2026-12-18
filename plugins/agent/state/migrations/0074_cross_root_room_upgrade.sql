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

ALTER TABLE agent_cross_root_outbox ADD COLUMN target_root TEXT;
ALTER TABLE agent_cross_root_outbox ADD COLUMN attempts INTEGER NOT NULL DEFAULT 0;
ALTER TABLE agent_cross_root_outbox ADD COLUMN last_error TEXT;
ALTER TABLE agent_cross_root_outbox ADD COLUMN remote_status TEXT;

UPDATE agent_cross_root_outbox
SET target_root = json_extract(request_json, '$.operation.targetRoot')
WHERE target_root IS NULL;

CREATE INDEX agent_cross_root_outbox_target_ready
    ON agent_cross_root_outbox(owner, target_root, next_attempt, op_id)
    WHERE next_attempt IS NOT NULL;

ALTER TABLE agent_room_remote_members ADD COLUMN member_title TEXT;
ALTER TABLE agent_room_remote_members ADD COLUMN root_name TEXT;
