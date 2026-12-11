/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

UPDATE meta
SET directory_revision = directory_revision + 1
WHERE singleton = 1
  AND EXISTS (
    SELECT 1
    FROM hosts h
    JOIN devices d
      ON d.host_root_id = h.root_id
     AND d.revoked_at_ms IS NULL
     AND trim(d.display_name) <> ''
     AND d.display_name <> 'host'
    WHERE h.revoked_at_ms IS NULL
      AND h.display_name = 'host'
  );

UPDATE hosts
SET display_name = (
    SELECT d.display_name
    FROM devices d
    WHERE d.host_root_id = hosts.root_id
      AND d.revoked_at_ms IS NULL
      AND trim(d.display_name) <> ''
      AND d.display_name <> 'host'
    ORDER BY d.joined_at_ms DESC, d.revision DESC
    LIMIT 1
),
revision = COALESCE(
    (SELECT directory_revision FROM meta WHERE singleton = 1),
    revision
)
WHERE revoked_at_ms IS NULL
  AND display_name = 'host'
  AND EXISTS (
    SELECT 1
    FROM devices d
    WHERE d.host_root_id = hosts.root_id
      AND d.revoked_at_ms IS NULL
      AND trim(d.display_name) <> ''
      AND d.display_name <> 'host'
  );
