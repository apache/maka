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

-- A check that reached its queue names its schedule there. Its first request id opens with the tail
-- of its own conversation id; a schedule that only wakes a conversation later does not match.
UPDATE session_control
SET configuration = json_set(configuration, '$.scheduleId', q.entry_json ->> '$.request.spec.trigger.schedule_id'),
    revision = session_control.revision + 1
FROM agent_queue_items q
WHERE q.session = session_control.id
  AND q.request BETWEEN substr(session_control.id, -32) AND substr(session_control.id, -32) || 'g'
  AND q.entry_json ->> '$.request.spec.trigger.kind' = 'schedule';
