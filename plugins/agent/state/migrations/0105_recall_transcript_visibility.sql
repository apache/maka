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

UPDATE agent_recall_messages AS d
SET transcript_visible = 0
FROM agent_session_history AS h
WHERE h.namespace_id = d.namespace_id AND h.sequence = d.sequence AND h.run = d.run
  AND (h.kind = 'model_interrupted' OR (h.kind = 'cell' AND h.tool_use_id IS NULL));
