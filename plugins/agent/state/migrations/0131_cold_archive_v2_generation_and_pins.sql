-- Licensed to the Apache Software Foundation (ASF) under one
-- or more contributor license agreements. See the NOTICE file
-- distributed with this work for additional information
-- regarding copyright ownership. The ASF licenses this file
-- to you under the Apache License, Version 2.0 (the
-- "License"); you may not use this file except in compliance
-- with the License. You may obtain a copy of the License at
--
--     http://www.apache.org/licenses/LICENSE-2.0
--
-- Unless required by applicable law or agreed to in writing,
-- software distributed under the License is distributed on an
-- "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
-- KIND, either express or implied. See the License for the
-- specific language governing permissions and limitations
-- under the License.

CREATE TABLE agent_archive_generations (
    namespace_id INTEGER PRIMARY KEY REFERENCES agent_namespaces(id) ON DELETE CASCADE,
    next_generation INTEGER NOT NULL DEFAULT 1 CHECK(next_generation >= 1),
    source_revision INTEGER NOT NULL DEFAULT 1 CHECK(source_revision >= 1)
);

ALTER TABLE agent_session_archives ADD COLUMN archive_generation INTEGER NOT NULL DEFAULT 1 CHECK(archive_generation >= 1);

INSERT INTO agent_archive_generations(namespace_id, next_generation)
SELECT namespace_id, archive_generation + 1 FROM agent_session_archives;

-- SQLite update_hook skips WITHOUT ROWID tables.
CREATE TABLE agent_archive_content_pins (
    namespace_id INTEGER NOT NULL REFERENCES agent_session_archives(namespace_id) ON DELETE CASCADE,
    content_id INTEGER NOT NULL REFERENCES contents(id),
    PRIMARY KEY(namespace_id, content_id)
);
CREATE INDEX agent_archive_content_pins_content ON agent_archive_content_pins(content_id);

DROP VIEW content_references;
CREATE VIEW content_references AS
    SELECT content_id FROM application_package_files
    UNION ALL SELECT outcome_content_id FROM application_operations WHERE outcome_content_id IS NOT NULL
    UNION ALL SELECT spec_content_id FROM agent_run_specs
    UNION ALL SELECT content_id FROM agent_request_specs
    UNION ALL SELECT content_id FROM agent_answer_parts
    UNION ALL SELECT body_content_id FROM agent_facts
    UNION ALL SELECT content_id FROM agent_content_pins
    UNION ALL SELECT body_content_id FROM agent_queue_events
    UNION ALL SELECT content_id FROM agent_queue_content_pins
    UNION ALL SELECT body_content_id FROM agent_session_artifact_registrations
    UNION ALL SELECT content_id FROM agent_session_artifact_registrations
    UNION ALL SELECT provenance_content_id FROM agent_session_artifact_registrations WHERE provenance_content_id IS NOT NULL
    UNION ALL SELECT content_id FROM agent_artifacts
    UNION ALL SELECT body_content_id FROM agent_standalone_cell_events
    UNION ALL SELECT content_id FROM agent_standalone_cell_pins
    UNION ALL SELECT spec_content_id FROM agent_usage_aux_specs
    UNION ALL SELECT body_content_id FROM agent_usage_aux_events
    UNION ALL SELECT manifest_content_id FROM agent_history_snapshots
    UNION ALL SELECT content_id FROM agent_history_snapshot_pins
    UNION ALL SELECT value_content_id FROM agent_session_values
    UNION ALL SELECT content_id FROM agent_cell_notifications
    UNION ALL SELECT content_id FROM agent_history_snapshot_run_refs
    UNION ALL SELECT content_id FROM agent_history_content_refs
    UNION ALL SELECT descriptor_content_id FROM agent_external_steering
    UNION ALL SELECT manifest_content_id FROM agent_history_snapshot_imports
    UNION ALL SELECT manifest_content_id FROM agent_history_snapshot_ingest_nodes
    UNION ALL SELECT content_id FROM agent_history_snapshot_ingest_frames
    UNION ALL SELECT content_id FROM agent_history_snapshot_inventory_pages
    UNION ALL SELECT content_id FROM agent_executor_profile_contents
    UNION ALL SELECT content_id FROM agent_archive_content_pins;

CREATE TRIGGER agent_archive_content_released AFTER DELETE ON agent_archive_content_pins BEGIN
    INSERT OR IGNORE INTO pending_content_releases(content_id) VALUES(OLD.content_id);
END;
