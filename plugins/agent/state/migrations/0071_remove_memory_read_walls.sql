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

-- Drop memory hidden-span redaction, archive/cell taint tracking, and cross-run
-- memory tool-input replay restriction triggers, views, tables, and indexes.
-- Core memory tables (agent_memories, agent_memory_versions, agent_memory_scopes,
-- agent_memory_evidence, agent_memory_matches, agent_memory_relations,
-- agent_memory_search, agent_memory_recall_keys, agent_memory_recall_terms) and
-- their search/recall triggers are preserved.

DROP TRIGGER IF EXISTS agent_memory_attachment_insert;
DROP TRIGGER IF EXISTS agent_memory_attachment_update;
DROP TRIGGER IF EXISTS agent_memory_cell_accept_insert;
DROP TRIGGER IF EXISTS agent_memory_cell_candidate_evidence;
DROP TRIGGER IF EXISTS agent_memory_cell_candidate_field;
DROP TRIGGER IF EXISTS agent_memory_cell_candidate_history;
DROP TRIGGER IF EXISTS agent_memory_cell_code_insert;
DROP TRIGGER IF EXISTS agent_memory_cell_event_insert;
DROP TRIGGER IF EXISTS agent_memory_cell_publication_insert;
DROP TRIGGER IF EXISTS agent_memory_cell_return_insert;
DROP TRIGGER IF EXISTS agent_memory_imported_tool_insert;
DROP TRIGGER IF EXISTS agent_memory_operation_field_insert;
DROP TRIGGER IF EXISTS agent_memory_recall_call_insert;
DROP TRIGGER IF EXISTS agent_memory_run_insert;
DROP TRIGGER IF EXISTS agent_memory_run_restriction_evidence;
DROP TRIGGER IF EXISTS agent_memory_run_restriction_history;
DROP TRIGGER IF EXISTS agent_memory_run_restriction_state;
DROP TRIGGER IF EXISTS agent_memory_run_restriction_version;
DROP TRIGGER IF EXISTS agent_memory_snapshot_index;
DROP TRIGGER IF EXISTS agent_memory_termination_field_insert;

DROP VIEW IF EXISTS agent_memory_cell_accept_source;
DROP VIEW IF EXISTS agent_memory_cell_candidate_source;
DROP VIEW IF EXISTS agent_memory_cell_code_fields;
DROP VIEW IF EXISTS agent_memory_cell_code_source;
DROP VIEW IF EXISTS agent_memory_cell_event_source;
DROP VIEW IF EXISTS agent_memory_cell_publication_source;
DROP VIEW IF EXISTS agent_memory_cell_return_source;
DROP VIEW IF EXISTS agent_memory_cell_routes;
DROP VIEW IF EXISTS agent_memory_cell_shared_routes;
DROP VIEW IF EXISTS agent_memory_failed_terminations;
DROP VIEW IF EXISTS agent_memory_hidden_spans;
DROP VIEW IF EXISTS agent_memory_imported_outputs;
DROP VIEW IF EXISTS agent_memory_imported_tool_source;
DROP VIEW IF EXISTS agent_memory_new_history;
DROP VIEW IF EXISTS agent_memory_operation_field_source;
DROP VIEW IF EXISTS agent_memory_operation_spans;
DROP VIEW IF EXISTS agent_memory_recall_attachment_source;
DROP VIEW IF EXISTS agent_memory_recall_call_source;
DROP VIEW IF EXISTS agent_memory_recall_outputs;
DROP VIEW IF EXISTS agent_memory_restricted_evidence;
DROP VIEW IF EXISTS agent_memory_return_segments;
DROP VIEW IF EXISTS agent_memory_run_restriction_source;
DROP VIEW IF EXISTS agent_memory_selected_readers;
DROP VIEW IF EXISTS agent_memory_selection_readers;
DROP VIEW IF EXISTS agent_memory_sibling_spans;
DROP VIEW IF EXISTS agent_memory_termination_fields;
DROP VIEW IF EXISTS agent_memory_termination_interruptions;
DROP VIEW IF EXISTS agent_memory_termination_receipts;

DROP TABLE IF EXISTS agent_memory_cell_candidates;
DROP TABLE IF EXISTS agent_memory_cell_observations;
DROP TABLE IF EXISTS agent_memory_cell_events;
DROP TABLE IF EXISTS agent_memory_run_restrictions;
DROP TABLE IF EXISTS agent_memory_shared_fields;
DROP TABLE IF EXISTS agent_memory_recall_attachments;
DROP TABLE IF EXISTS agent_memory_recall_calls;
DROP TABLE IF EXISTS agent_memory_imported_tools;
DROP TABLE IF EXISTS agent_memory_snapshot_outputs;
DROP TABLE IF EXISTS agent_memory_indexed_snapshots;
DROP TABLE IF EXISTS agent_memory_read_aliases;
DROP TABLE IF EXISTS agent_memory_history_boundary;
DROP TABLE IF EXISTS agent_memory_legacy_recap_history;
DROP TABLE IF EXISTS agent_memory_tool_inputs;

DROP INDEX IF EXISTS agent_memory_interruption_attempt;

-- Recreate agent_memory_run_insert without agent_memory_read_aliases so
-- agent_run_specs.original_user_run continues to be populated on insert.
CREATE TRIGGER agent_memory_run_insert AFTER INSERT ON agent_run_specs BEGIN
 UPDATE agent_run_specs SET original_user_run=CASE maka_content_text(b.payload,b.encoding)->>'$.memoryAdmission'
  WHEN 'enabled' THEN 1 WHEN 'disabled' THEN 1 WHEN 'excluded' THEN 0 END
 FROM contents b WHERE run=NEW.run AND b.id=NEW.spec_content_id;
END;
