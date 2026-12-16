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


DROP TABLE agent_computer_native_turn_fences;
DROP TABLE agent_computer_native_bindings;
DROP TABLE agent_computer_grants;
DROP TABLE agent_computer_authorizations;
DROP TABLE agent_computer_activities;
DROP TABLE agent_computer_stops;
DROP TABLE agent_computer_subjects;
DROP TABLE agent_computer_revocations;

CREATE TEMP TABLE retired_interactions(request TEXT PRIMARY KEY);
INSERT INTO retired_interactions
SELECT request FROM agent_interaction_requests
WHERE record_json->>'$.request.kind'='computer_app'
   OR (record_json->>'$.request.kind'='client_capability'
       AND record_json->>'$.request.target.capability'='computer_use');

INSERT INTO retired_interactions
SELECT request FROM agent_interaction_requests
WHERE record_json->>'$.request.kind'='session_approval'
  AND (record_json->>'$.request.answer.kind'='computer_app'
       OR record_json->>'$.request.requestId' IN retired_interactions);

DELETE FROM agent_interaction_pending WHERE request IN retired_interactions;
DELETE FROM agent_interaction_grants WHERE request IN retired_interactions;
DELETE FROM agent_interaction_capabilities
WHERE request IN retired_interactions OR target->>'$.capability'='computer_use';

UPDATE agent_interaction_requests
SET record_json=json_set(record_json,'$.request',json_object(
    'kind','historical',
    'toolUseId',record_json->>'$.request.toolUseId',
    'summary',CASE record_json->>'$.request.kind'
        WHEN 'computer_app' THEN printf('%s (%s, %s) · %s · %s',
            record_json->>'$.request.display.name',record_json->>'$.request.target.scope.platform',
            record_json->>'$.request.target.scope.applicationId',record_json->>'$.request.display.appPath',
            record_json->>'$.request.nativeOperationId')
        WHEN 'session_approval' THEN printf('%s / %s · %s',
            record_json->>'$.request.sessionId',record_json->>'$.request.requestId',
            record_json->>'$.request.answer.decision')
        ELSE printf('%s / %s · %s',record_json->>'$.request.target.serverId',
            record_json->>'$.request.target.toolName',record_json->>'$.request.target.capability')
    END)),
    approval=NULL,binding_json=NULL,basis_json=NULL
WHERE request IN retired_interactions;

UPDATE agent_interaction_outcomes
SET eligible=0, outcome_json=CASE WHEN outcome_json->>'$.kind'='closure' THEN outcome_json
    ELSE json_set(outcome_json,'$.kind','historical_decision') END
WHERE request IN retired_interactions;

WITH unanswered AS (
    SELECT r.request,r.session,r.created_at,
        row_number() OVER (PARTITION BY r.session ORDER BY r.revision) AS ordinal
    FROM retired_interactions t JOIN agent_interaction_requests r USING(request)
    LEFT JOIN agent_interaction_outcomes o USING(request)
    WHERE o.request IS NULL
), heads AS MATERIALIZED (
    SELECT session,max(
        coalesce((SELECT revision FROM agent_interaction_heads WHERE session=s.session),0),
        (SELECT max(revision) FROM agent_interaction_requests WHERE session=s.session),
        coalesce((SELECT max(revision) FROM agent_interaction_outcomes WHERE session=s.session),0)
    ) AS revision FROM (SELECT DISTINCT session FROM unanswered) s
)
INSERT INTO agent_interaction_outcomes(request,session,revision,outcome_json,eligible)
SELECT request,session,revision+ordinal,
    json_object('kind','closure','reason','host_restarted',
                'committedAt',max(created_at,unixepoch()*1000)),0
FROM unanswered JOIN heads USING(session);

INSERT INTO agent_interaction_heads(session,revision)
SELECT session,max(revision) FROM agent_interaction_outcomes
WHERE request IN retired_interactions GROUP BY session
ON CONFLICT(session) DO UPDATE SET revision=max(revision,excluded.revision);
DROP TABLE retired_interactions;
