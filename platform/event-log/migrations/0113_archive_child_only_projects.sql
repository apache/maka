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

UPDATE projects
SET archived_at = CAST(unixepoch('subsec') * 1000 AS INTEGER)
WHERE archived_at IS NULL AND id IN (
    SELECT i.project_id
    FROM session_control AS s
    JOIN workspace_bindings AS b ON b.id = json_extract(s.configuration, '$.workspace.id')
    JOIN project_identities AS i ON i.id = json_extract(b.workspace_json, '$.projectId')
    GROUP BY i.project_id
    HAVING count(*) = count(json_extract(s.configuration, '$.parentSessionId'))
);
