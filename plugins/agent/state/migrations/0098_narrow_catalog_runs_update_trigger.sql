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

-- Narrow agent_catalog_runs_update so activity-only run state transitions
-- (live, terminal, stopped, blocked, unknown_effects, cleanup_pending,
-- terminal_sequence, late_sequence) do not invalidate structural catalog
-- pagination cursors.
DROP TRIGGER IF EXISTS agent_catalog_runs_update;

CREATE TRIGGER agent_catalog_runs_update AFTER UPDATE ON agent_catalog_runs
WHEN OLD.owner IS NOT NEW.owner
  OR OLD.session IS NOT NEW.session
  OR OLD.admission_sequence IS NOT NEW.admission_sequence
BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;
