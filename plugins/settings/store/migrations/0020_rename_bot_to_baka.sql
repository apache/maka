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

ALTER TABLE channel_outbox RENAME COLUMN bot_session_id TO baka_session_id;
ALTER TABLE channel_outbox RENAME COLUMN bot_outbox_sequence TO baka_outbox_sequence;

UPDATE runtime_policy
SET document = json_remove(
    CASE
        WHEN json_type(document, '$.policy.bakaChoiceAutoExpire') IS NULL
        THEN json_set(
            document,
            '$.policy.bakaChoiceAutoExpire',
            json_extract(document, '$.policy.botChoiceAutoExpire')
        )
        ELSE document
    END,
    '$.policy.botChoiceAutoExpire'
)
WHERE json_type(document, '$.policy.botChoiceAutoExpire') IS NOT NULL;
