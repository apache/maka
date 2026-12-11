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

DROP INDEX IF EXISTS agent_memory_cell_tool;
DROP INDEX IF EXISTS agent_facts_diagnostics_tail;
DROP INDEX IF EXISTS agent_session_history_session;
DROP INDEX IF EXISTS agent_session_history_run;
CREATE INDEX agent_session_history_run ON agent_session_history(run, step, kind)
WHERE kind NOT IN ('cell', 'external_task_observed', 'external_effect');
DROP INDEX IF EXISTS agent_session_history_kind;
CREATE INDEX agent_session_history_kind ON agent_session_history(namespace_id, kind)
WHERE kind NOT IN ('cell', 'external_task_observed', 'external_effect');

DROP VIEW IF EXISTS agent_run_content;
CREATE VIEW agent_run_content AS
 SELECT run, content_id FROM agent_content_pins
 UNION ALL
 SELECT run, body_content_id AS content_id FROM agent_facts
 WHERE NOT EXISTS (
  SELECT 1 FROM agent_content_pins d WHERE d.run=agent_facts.run AND d.content_id=agent_facts.body_content_id
 )
 UNION ALL
 SELECT a.run, p.content_id
 FROM agent_history_snapshot_adoptions a
 JOIN agent_history_snapshot_pins p ON p.snapshot=a.snapshot
 WHERE NOT EXISTS (
  SELECT 1 FROM agent_content_pins d WHERE d.run=a.run AND d.content_id=p.content_id
 )
 AND NOT EXISTS (
  SELECT 1 FROM agent_facts f WHERE f.run=a.run AND f.body_content_id=p.content_id
 );

DELETE FROM agent_content_pins
WHERE EXISTS (
 SELECT 1 FROM agent_facts f
 WHERE f.run = agent_content_pins.run AND f.body_content_id = agent_content_pins.content_id
);

UPDATE agent_session_history
SET prefix_digest = unhex(substr(prefix_digest, 8))
WHERE typeof(prefix_digest) = 'text'
  AND substr(prefix_digest, 1, 7) = 'sha256:'
  AND length(prefix_digest) = 71;
