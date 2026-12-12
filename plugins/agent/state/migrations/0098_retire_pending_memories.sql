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

CREATE TEMP TABLE retired_memory_candidates (
    namespace TEXT NOT NULL, scope TEXT NOT NULL, id TEXT NOT NULL,
    PRIMARY KEY(namespace,id,scope)
) WITHOUT ROWID;
INSERT INTO retired_memory_candidates
    SELECT namespace,scope,id FROM agent_memories WHERE state='unresolved';

UPDATE agent_memory_scopes SET revision=revision+1
    WHERE (namespace,scope) IN (SELECT namespace,scope FROM retired_memory_candidates);
DELETE FROM agent_memory_relations
    WHERE kind='conflict'
       OR (namespace,scope,id) IN retired_memory_candidates
       OR (namespace,scope,target) IN retired_memory_candidates;
DELETE FROM agent_memory_recall_terms WHERE rowid IN (
    SELECT seq FROM agent_memory_recall_keys WHERE (namespace,scope,id) IN retired_memory_candidates
);
DELETE FROM agent_memory_recall_keys WHERE (namespace,scope,id) IN retired_memory_candidates;
DELETE FROM agent_memory_evidence WHERE (namespace,scope,id) IN retired_memory_candidates;
DELETE FROM agent_memory_matches WHERE (namespace,scope,id) IN retired_memory_candidates;
DELETE FROM agent_memory_versions WHERE (namespace,scope,id) IN retired_memory_candidates;
DELETE FROM agent_memories WHERE (namespace,scope,id) IN retired_memory_candidates;

UPDATE agent_memory_automatic_receipts AS receipt
SET (result,outcome) = (
    SELECT json_set(receipt.result,'$.results',json_group_array(json(entry) ORDER BY position)),
           CASE WHEN max(entry->>'$.kind' IN ('created','revised','evidence_added'))
                THEN 'saved' ELSE 'empty' END
    FROM (
        SELECT item.key AS position,
               CASE WHEN item.value->>'$.kind'='unresolved'
                      OR (item.value->>'$.kind'='evidence_added' AND EXISTS (
                          SELECT 1 FROM retired_memory_candidates
                          WHERE namespace=receipt.owner AND id=item.value->>'$.id'
                      ))
                    THEN '{"kind":"skipped_conflict"}' ELSE item.value END AS entry
        FROM json_each(receipt.result,'$.results') item
    )
)
WHERE result IS NOT NULL AND EXISTS (
    SELECT 1 FROM json_each(result,'$.results') item
    WHERE item.value->>'$.kind'='unresolved'
       OR (item.value->>'$.kind'='evidence_added' AND EXISTS (
           SELECT 1 FROM retired_memory_candidates
           WHERE namespace=receipt.owner AND id=item.value->>'$.id'
       ))
);
DROP TABLE retired_memory_candidates;
