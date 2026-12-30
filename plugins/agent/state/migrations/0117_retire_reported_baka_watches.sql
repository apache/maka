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

WITH legacy AS (
    SELECT key, substr(key, instr(key, 'watch/') + length('watch/')) AS worker,
           value_json ->> 'notified' AS notified
    FROM plugin_data
    WHERE package_id = 'maka.baka' AND scope_id = 'profile'
      AND (key GLOB 'watch/*' OR key GLOB 'ma_*_watch/*')
      AND value_json IS NOT NULL AND json_type(value_json, '$.mode') IS NULL
), reported AS MATERIALIZED (
    SELECT key, notified FROM legacy
    WHERE notified = (
        SELECT CASE WHEN terminal IS NOT NULL THEN run END
        FROM agent_runs WHERE session = worker ORDER BY admission_sequence DESC LIMIT 1
    ) AND NOT EXISTS (
        SELECT 1 FROM agent_queue_items WHERE session = worker AND state = 'pending'
    )
)
UPDATE plugin_data
SET value_json = NULL, revision = revision + 1
WHERE package_id = 'maka.baka' AND scope_id = 'profile'
  AND (key IN (SELECT key FROM reported)
       OR (key GLOB '*cursor/maka://root/*/session/*'
           AND (substr(key, 1, instr(key, 'cursor/') - 1) || 'watch/' ||
                substr(key, instr(key, '/session/') + length('/session/')), value_json ->> 'finished')
               IN (SELECT key, notified FROM reported)));
