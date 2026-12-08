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

-- Remove retired projectDirectoryRoots and pending roots from persisted deployment JSON.
UPDATE deployment
SET configuration = json_remove(configuration, '$.projectDirectoryRoots')
WHERE singleton = 1
  AND json_type(configuration, '$.projectDirectoryRoots') IS NOT NULL;

UPDATE deployment_update
SET target = json_remove(target, '$.roots', '$.deployment.projectDirectoryRoots')
WHERE singleton = 1
  AND (
    json_type(target, '$.roots') IS NOT NULL
    OR json_type(target, '$.deployment.projectDirectoryRoots') IS NOT NULL
  );

-- Drop retired roots-only pending updates that no longer change executable, mode, or listener.
DELETE FROM deployment_update
WHERE singleton = 1
  AND EXISTS (
    SELECT 1 FROM deployment d
    WHERE d.singleton = 1
      AND json_extract(deployment_update.target, '$.deployment.sha256') = json_extract(d.configuration, '$.sha256')
      AND json_extract(deployment_update.target, '$.deployment.mode') = json_extract(d.configuration, '$.mode')
      AND json_extract(deployment_update.target, '$.deployment.websocket') = json_extract(d.configuration, '$.websocket')
  );

PRAGMA user_version = 3;
