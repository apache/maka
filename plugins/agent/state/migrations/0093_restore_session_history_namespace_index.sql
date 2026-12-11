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

-- Restore full (namespace_id) and (run) indexes invalidated by 0090.
-- agent_session_history's PRIMARY KEY is sequence alone, and 0090 narrowed
-- agent_session_history_kind / agent_session_history_run to partial indexes,
-- leaving namespace-scoped queries, foreign-key checks on DELETE FROM
-- agent_run_specs, and covered-run replay without full index coverage.
CREATE INDEX IF NOT EXISTS agent_session_history_session
    ON agent_session_history(namespace_id);
CREATE INDEX IF NOT EXISTS agent_session_history_run_fk
    ON agent_session_history(run);
