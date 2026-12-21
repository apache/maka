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

UPDATE session_control
SET configuration = json_set(configuration, '$.title', 'Baka'),
    revision = revision + 1
WHERE id IN (
    SELECT value_json ->> 'sessionId'
    FROM plugin_data
    WHERE package_id = 'maka.bot' AND scope_id = 'profile'
      AND (key = 'bot' OR key GLOB '*_bot')
      AND json_type(value_json, '$.sessionId') = 'text'
      AND instr(value_json ->> 'sessionId', substr(key, 1, length(key) - 3)) = 1
)
AND archived = 0
AND coalesce(json_extract(configuration, '$.title'), '') IN ('', 'Bot', 'Maka Bot');

UPDATE session_catalog_revision SET revision = revision + 1 WHERE singleton = 1 AND changes() > 0;
UPDATE agent_catalog_revision SET revision = revision + 1 WHERE singleton = 1 AND changes() > 0;
