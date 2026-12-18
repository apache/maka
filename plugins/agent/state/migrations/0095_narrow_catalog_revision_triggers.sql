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

-- Replace the coarse per-fact catalog revision trigger with triggers on the
-- catalog projection tables so non-catalog facts (tool calls, cells, usage)
-- do not invalidate catalog revisions and stall paginated catalog readers.
DROP TRIGGER IF EXISTS agent_catalog_fact_insert;

CREATE TRIGGER agent_catalog_runs_insert AFTER INSERT ON agent_catalog_runs BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;

CREATE TRIGGER agent_catalog_runs_update AFTER UPDATE ON agent_catalog_runs
WHEN OLD.owner IS NOT NEW.owner
  OR OLD.session IS NOT NEW.session
  OR OLD.admission_sequence IS NOT NEW.admission_sequence
  OR OLD.live IS NOT NEW.live
  OR OLD.terminal IS NOT NEW.terminal
  OR OLD.stopped IS NOT NEW.stopped
  OR OLD.blocked IS NOT NEW.blocked
  OR OLD.unknown_effects IS NOT NEW.unknown_effects
  OR OLD.cleanup_pending IS NOT NEW.cleanup_pending
  OR OLD.terminal_sequence IS NOT NEW.terminal_sequence
  OR OLD.late_sequence IS NOT NEW.late_sequence
BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;

CREATE TRIGGER agent_catalog_runs_delete AFTER DELETE ON agent_catalog_runs BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;

CREATE TRIGGER agent_catalog_messages_insert AFTER INSERT ON agent_catalog_messages BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;

CREATE TRIGGER agent_catalog_messages_update AFTER UPDATE ON agent_catalog_messages
WHEN OLD.message IS NOT NEW.message
  OR OLD.at IS NOT NEW.at
  OR OLD.preview IS NOT NEW.preview
BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;

CREATE TRIGGER agent_catalog_messages_delete AFTER DELETE ON agent_catalog_messages BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;

CREATE TRIGGER agent_interaction_pending_insert AFTER INSERT ON agent_interaction_pending BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;

CREATE TRIGGER agent_interaction_pending_delete AFTER DELETE ON agent_interaction_pending BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;

CREATE TRIGGER agent_history_snapshot_adoptions_insert AFTER INSERT ON agent_history_snapshot_adoptions BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;

CREATE TRIGGER agent_history_snapshot_adoptions_delete AFTER DELETE ON agent_history_snapshot_adoptions BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;

CREATE TRIGGER agent_history_snapshot_catalog_insert AFTER INSERT ON agent_history_snapshot_catalog BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;

CREATE TRIGGER agent_history_snapshot_catalog_update AFTER UPDATE ON agent_history_snapshot_catalog
WHEN OLD.summary_json IS NOT NEW.summary_json
BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;

CREATE TRIGGER agent_history_snapshot_catalog_delete AFTER DELETE ON agent_history_snapshot_catalog BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;
