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

-- Restore the full (namespace_id, sequence) index dropped in 0090.
-- agent_session_history's PRIMARY KEY is sequence alone, and 0090 narrowed
-- agent_session_history_kind to a partial index, leaving namespace-scoped
-- tail/head/catch-up queries with no usable index.
CREATE INDEX IF NOT EXISTS agent_session_history_session
    ON agent_session_history(namespace_id);
