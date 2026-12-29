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

CREATE TEMP TABLE retired_baka_workers (
    worker TEXT, session TEXT, owner TEXT, protected INTEGER,
    PRIMARY KEY(worker, session)
) WITHOUT ROWID;

WITH RECURSIVE
current_baka(id) AS MATERIALIZED (
    SELECT value_json ->> 'sessionId' FROM plugin_data
    WHERE package_id='maka.baka' AND scope_id='profile' AND value_json IS NOT NULL
      AND (key='baka' OR key GLOB 'ma_*_baka') AND value_json ->> 'sessionId' IS NOT NULL
), managers(id) AS (
    SELECT id FROM current_baka
    UNION
    SELECT substr(key,instr(key,'former/')+length('former/')) FROM plugin_data
    WHERE package_id='maka.baka' AND scope_id='profile' AND value_json IS NOT NULL
      AND (key GLOB 'former/*' OR key GLOB 'ma_*_former/*')
    UNION
    SELECT substr(path,1,instr(path,'/')-1) FROM (
        SELECT substr(key,instr(key,'outbox/')+length('outbox/')) AS path FROM plugin_data
        WHERE package_id='maka.baka' AND scope_id='profile' AND value_json IS NOT NULL
          AND (key GLOB 'outbox/*/*' OR key GLOB 'ma_*_outbox/*/*')
    )
), watches(id,live) AS MATERIALIZED (
    SELECT substr(key,instr(key,'watch/')+length('watch/')), value_json IS NOT NULL FROM plugin_data
    WHERE package_id='maka.baka' AND scope_id='profile'
      AND (key GLOB 'watch/*' OR key GLOB 'ma_*_watch/*')
), roots AS MATERIALIZED (
    SELECT s.id AS worker, r.owner
    FROM managers b
    CROSS JOIN session_control s ON json_extract(s.configuration,'$.parentSessionId')=b.id
    JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1
    JOIN agent_runs r ON r.run=(
        SELECT run FROM agent_runs WHERE session=s.id ORDER BY admission_sequence DESC LIMIT 1
    )
    WHERE s.archived=0 AND r.local=1 AND r.terminal IS NOT NULL
      AND NOT EXISTS (SELECT 1 FROM session_retirements d WHERE d.session_id=s.id)
      AND (b.id IN current_baka OR s.id IN (SELECT id FROM watches))
), sides(parent,child) AS MATERIALIZED (
    SELECT coalesce(lineage ->> '$.origin.parent_session_id', lineage ->> '$.branch.parent_session_id'), session
    FROM agent_catalog_controls
    WHERE coalesce(lineage ->> '$.origin.side', lineage ->> '$.branch.side')=1
), tree(worker,session) AS (
    SELECT worker,worker FROM roots
    UNION
    SELECT t.worker,s.id FROM tree t CROSS JOIN session_control s
      ON json_extract(s.configuration,'$.parentSessionId')=+t.session
    UNION
    SELECT t.worker,child FROM tree t JOIN sides ON sides.parent=+t.session
)
INSERT INTO retired_baka_workers
SELECT t.worker,s.id,r.owner,
       s.catalog_unpinned=0 OR s.updated_at<>s.created_at OR s.revision>=9007199254740991
       OR s.id IN (SELECT id FROM watches WHERE live)
       OR s.id IN (
           SELECT substr(key,instr(key,'/session/')+length('/session/')) FROM plugin_data
           WHERE package_id='maka.baka' AND scope_id='profile' AND value_json IS NOT NULL
             AND key GLOB '*cursor/maka://root/*/session/*'
       )
       OR EXISTS (SELECT 1 FROM agent_rooms a WHERE a.session=s.id)
       OR EXISTS (SELECT 1 FROM agent_queue_items q WHERE q.session=s.id AND q.state='pending')
FROM tree t CROSS JOIN roots r ON r.worker=t.worker
CROSS JOIN session_control s ON s.id=t.session
CROSS JOIN session_creations c ON c.session_id=s.id AND c.ready=1 AND c.visible=1
WHERE s.archived=0 AND NOT EXISTS (SELECT 1 FROM session_retirements d WHERE d.session_id=s.id);
