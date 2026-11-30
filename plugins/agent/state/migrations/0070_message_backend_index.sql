-- Licensed to the Apache Software Foundation (ASF) under one
-- or more contributor license agreements. See the NOTICE file
-- distributed with this work for additional information
-- regarding copyright ownership. The ASF licenses this file
-- to you under the Apache License, Version 2.0 (the
-- "License"); you may not use this file except in compliance
-- with the License. You may obtain a copy of the License at
--
--     http://www.apache.org/licenses/LICENSE-2.0
--
-- Unless required by applicable law or agreed to in writing,
-- software distributed under the License is distributed on an
-- "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
-- KIND, either express or implied. See the License for the
-- specific language governing permissions and limitations
-- under the License.

ALTER TABLE agent_catalog_runs ADD COLUMN message_backend INTEGER NOT NULL DEFAULT 0 CHECK(message_backend IN (0,1));
UPDATE agent_catalog_runs AS k SET message_backend=1
FROM agent_run_specs AS s JOIN contents AS b ON b.id=s.spec_content_id
WHERE s.run=k.run AND maka_content_text(b.payload,b.encoding)->>'$.origin.kind'='local'
 AND maka_content_text(b.payload,b.encoding)->>'$.trigger.kind' IN ('message','checkpoint_handoff');
CREATE INDEX agent_catalog_message_backend ON agent_catalog_runs(owner,session,admission_sequence DESC)
 WHERE message_backend=1;
