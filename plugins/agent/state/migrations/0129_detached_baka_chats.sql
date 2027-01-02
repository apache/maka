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

-- The next registration in the same profile ends a former Baka term.
WITH terms AS MATERIALIZED (
    SELECT b.key, min(s.created_at) OVER (
        PARTITION BY substr(b.key, 1, instr(b.key, 'former/') - 1) ORDER BY s.created_at
        GROUPS BETWEEN 1 FOLLOWING AND 1 FOLLOWING
    ) AS replaced_at
    FROM plugin_data b
    JOIN session_control s ON s.id=substr(b.key, instr(b.key, 'former/') + length('former/'))
    WHERE b.package_id='maka.baka' AND b.scope_id='profile' AND b.value_json IS NOT NULL
      AND (b.key GLOB 'former/*' OR b.key GLOB 'ma_*_former/*')
)
UPDATE plugin_data AS b
SET value_json=json_set(b.value_json, '$.replacedAt', terms.replaced_at), revision=b.revision+1
FROM terms
WHERE b.package_id='maka.baka' AND b.scope_id='profile' AND b.key=terms.key
  AND terms.replaced_at IS NOT NULL;

UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1 AND changes()>0;

CREATE TEMP TABLE detached_chat_candidates AS
WITH cursors AS (
    SELECT substr(key, 1, instr(key, 'cursor/') - 1) AS prefix,
           substr(key, instr(key, 'maka://root/')) AS qualified,
           substr(key, instr(key, '/session/') + length('/session/')) AS session,
           value_json IS NOT NULL AS cursor_live
    FROM plugin_data
    WHERE package_id='maka.baka' AND scope_id='profile'
      AND key GLOB '*cursor/maka://root/*/session/*'
)
SELECT prefix, session, qualified, cursor_live, substr(qualified,13,instr(qualified,'/session/')-13) AS domain
FROM cursors
JOIN session_control s ON s.id=session
JOIN plugin_data w ON w.package_id='maka.baka' AND w.scope_id='profile'
    AND w.key=prefix || 'watch/' || session AND w.value_json IS NULL
WHERE json_extract(s.configuration,'$.parentSessionId') IS NOT NULL;

CREATE INDEX detached_chat_member ON detached_chat_candidates(prefix,qualified);
CREATE TEMP TABLE detached_receipts(prefix TEXT, id TEXT, domain TEXT, owner TEXT);
CREATE INDEX detached_receipts_id ON detached_receipts(id,prefix,domain);
