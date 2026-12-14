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

-- Bot worker watches no longer cache their own backend/workspace route; the
-- wake pass resolves the Bot's current route. Keep only the last reported Run.
UPDATE plugin_data
SET value_json = json_object('notified', json_extract(value_json, '$.notified')),
    revision = revision + 1
WHERE package_id = 'maka.bot'
  AND scope_id = 'profile'
  AND key GLOB 'ma_*_watch/*'
  AND value_json IS NOT NULL;
