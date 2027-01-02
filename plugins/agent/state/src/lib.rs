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

//! Canonical Agent facts and deterministic transactional indexes on the original Root.
//! This crate does not choose a next action, schedule work, or recreate live grants.
pub mod artifacts;
pub mod cells;
pub mod cold_archive;
pub mod cross_root;
pub mod diagnostics;
mod ephemeral_prompts;
pub mod external_effects;
pub mod external_publication;
pub mod external_steering;
pub mod fold;
pub mod interactions;
pub mod memory;
mod migrate_v101;
mod migrate_v115;
mod migrate_v118;
mod migrate_v121;
mod migrate_v124;
mod migrate_v129;
mod migrate_v90;
mod migrate_v96;
mod namespace;
pub mod operation;
pub mod queue;
pub mod recall;
pub mod room;
pub mod session_catalog;
pub mod session_groups;
pub mod session_history;
mod sql;
pub mod storage;
mod store;
#[cfg(feature = "turso-amax")]
pub mod turso_amax;
pub mod usage;
pub use sql::RunSteeringRefs;
pub use store::{
    Admission, AdmissionGuard, AnswerPage, CallerFence, CallerStatus, CellChildAdmission,
    CellChildAdmissionOutcome, Change, CleanupFrontier, Commit, ContentBlob, DriverClaim,
    DriverDomain, DriverPurpose, Head, ImmutableContentBody, LatestRun, LiveAuthority, LocalResult,
    ModelCleanupItem, NotificationAttention, NotificationState, ProviderToolLookup,
    PublicationRead, ReadyCause, ReadyRun, RunObservation, SessionObligation, SessionQuiescence,
    SessionQuiescenceGuard, StopOutcome, StopRun, Store, unarchived_descendants_in_tx,
};

pub const MIGRATIONS: &[maka_event_log::migration::Migration] = &[
    maka_event_log::migration::Migration {
        version: 2,
        description: "agent canonical execution",
        sql: include_str!("../migrations/0002_agent.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 3,
        description: "agent request queue",
        sql: include_str!("../migrations/0003_queue.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 4,
        description: "agent interactions",
        sql: include_str!("../migrations/0004_interactions.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 5,
        description: "agent artifact manifests",
        sql: include_str!("../migrations/0005_artifacts.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 6,
        description: "agent session history",
        sql: include_str!("../migrations/0006_session_history.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 7,
        description: "agent session catalog",
        sql: include_str!("../migrations/0007_session_catalog.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 8,
        description: "durable cells",
        sql: include_str!("../migrations/0008_cells.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 9,
        description: "agent computer observations",
        sql: include_str!("../migrations/0009_computer.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 10,
        description: "external Host effects",
        sql: include_str!("../migrations/0010_external_effects.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 11,
        description: "agent usage and recall",
        sql: include_str!("../migrations/0011_usage_recall.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 12,
        description: "external task steering",
        sql: include_str!("../migrations/0012_external_steering.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 13,
        description: "immutable history snapshots",
        sql: include_str!("../migrations/0013_history_snapshot.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 14,
        description: "canonical continuation successor references",
        sql: include_str!("../migrations/0014_continuation.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 16,
        description: "immutable history snapshot ingestion",
        sql: include_str!("../migrations/0016_snapshot_ingest.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 17,
        description: "external workspace publication",
        sql: include_str!("../migrations/0017_external_publication.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 18,
        description: "immutable history snapshot positions",
        sql: include_str!("../migrations/0018_snapshot_positions.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 19,
        description: "immutable history snapshot navigation",
        sql: include_str!("../migrations/0019_snapshot_navigation.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 20,
        description: "safe canonical diagnostic projection",
        sql: include_str!("../migrations/0020_diagnostics.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 21,
        description: "immutable history snapshot catalog metadata",
        sql: include_str!("../migrations/0021_snapshot_catalog.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 22,
        description: "sparse historical source and diagnostic read indexes",
        sql: include_str!("../migrations/0022_read_indexes.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 24,
        description: "native input source and turn interruption indexes",
        sql: include_str!("../migrations/0024_native_turn_fence.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 25,
        description: "immutable snapshot model fact metadata",
        sql: include_str!("../migrations/0025_snapshot_model_metadata.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 26,
        description: "canonical transport and successful finish projections",
        sql: include_str!("../migrations/0026_execution_fences.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 27,
        description: "indexed material reference lookups",
        sql: include_str!("../migrations/0027_material_reference_indexes.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 28,
        description: "indexed ingest content foreign keys",
        sql: include_str!("../migrations/0028_ingest_content_reference_indexes.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 29,
        description: "original external task cleanup frontier",
        sql: include_str!("../migrations/0029_external_cleanup.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 30,
        description: "indexed original model cleanup and final settlement",
        sql: include_str!("../migrations/0030_model_cleanup.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 31,
        description: "indexed imported history positions",
        sql: include_str!("../migrations/0031_imported_history_position.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 32,
        description: "compact history search",
        sql: include_str!("../migrations/0032_compact_history_search.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 33,
        description: "derive adopted Run content",
        sql: include_str!("../migrations/0033_derived_snapshot_adoption.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 34,
        description: "locate immutable inventory pages",
        sql: include_str!("../migrations/0034_snapshot_inventory_pages.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 35,
        description: "own executor profile contents",
        sql: include_str!("../migrations/0035_profile_content_owners.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 37,
        description: "track proactive summary attempts",
        sql: include_str!("../migrations/0037_proactive_summary.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 38,
        description: "subagent presets",
        sql: include_str!("../migrations/0038_subagent_presets.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 39,
        description: "index external assistant messages in the session catalog",
        sql: include_str!("../migrations/0039_external_catalog_messages.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 40,
        description: "session rooms and messages",
        sql: include_str!("../migrations/0040_rooms.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 41,
        description: "index history tool result metadata",
        sql: include_str!("../migrations/0041_history_tool_metadata.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 43,
        description: "scoped ordinary memory",
        sql: include_str!("../migrations/0043_memory.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 44,
        description: "memory assertion metadata",
        sql: include_str!("../migrations/0044_memory_metadata.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 45,
        description: "memory version evidence",
        sql: include_str!("../migrations/0045_memory_evidence.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 46,
        description: "memory write resolution",
        sql: include_str!("../migrations/0046_memory_resolution.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 47,
        description: "missing external tool returns",
        sql: include_str!("../migrations/0047_missing_external_returns.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 48,
        description: "permission grant sources",
        sql: include_str!("../migrations/0048_permission_grant_sources.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 49,
        description: "session removal foreign-key indexes",
        sql: include_str!("../migrations/0049_session_removal_fk_indexes.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 50,
        description: "persist run output-limit continuation count",
        sql: include_str!("../migrations/0050_output_limit_continuations.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 51,
        description: "current memory recall and restricted evidence",
        sql: include_str!("../migrations/0051_memory_recall.sql"),
        configure: Some(memory::configure_legacy_v51),
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 52,
        description: "room members, topic, reactions, pins, edits, and full-text search",
        sql: include_str!("../migrations/0052_room_overhaul.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 53,
        description: "persist consecutive retry streak state on runs",
        sql: include_str!("../migrations/0053_retry_streak.sql"),
        configure: None,
        data: Some(sql::migrate_retry_streak),
    },
    maka_event_log::migration::Migration {
        version: 54,
        description: "repair reordered queue projections",
        sql: include_str!("../migrations/0054_queue_reorder_projection.sql"),
        configure: None,
        data: Some(queue::rebuild_queue_projections),
    },
    maka_event_log::migration::Migration {
        version: 55,
        description: "index ended-unknown external effect observations and redaction links",
        sql: include_str!("../migrations/0055_external_effect_ended_unknown.sql"),
        configure: None,
        data: Some(recall::migrate_external_effect_observations),
    },
    maka_event_log::migration::Migration {
        version: 56,
        description: "session-scoped message submission keys",
        sql: include_str!("../migrations/0056_message_submissions.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 57,
        description: "track pinned memory, source visibility and legacy read provenance",
        sql: include_str!("../migrations/0057_pinned_memory.sql"),
        configure: None,
        data: Some(memory::migrate_pinned::migrate),
    },
    maka_event_log::migration::Migration {
        version: 58,
        description: "drop session visibility taint tracking and simplify memory replay",
        sql: include_str!("../migrations/0058_simplify_memory_replay.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 59,
        description: "drop redundant duplicate and prefix indexes",
        sql: include_str!("../migrations/0059_drop_duplicate_indexes.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 60,
        description: "drop stored folded column from agent_recall_messages",
        sql: include_str!("../migrations/0060_drop_recall_folded.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 61,
        description: "deduplicate Recall indexing at source and coalesce external streaming deltas",
        sql: include_str!("../migrations/0061_dedup_recall_index.sql"),
        configure: None,
        data: Some(recall::migrate_v58::run),
    },
    maka_event_log::migration::Migration {
        version: 62,
        description: "intern namespace surrogate keys for history and recall",
        sql: include_str!("../migrations/0062_namespace_surrogate_keys.sql"),
        configure: None,
        data: Some(namespace::migrate_namespace_surrogate_keys),
    },
    maka_event_log::migration::Migration {
        version: 64,
        description: "decode compressed contents in agent views and triggers",
        sql: include_str!("../migrations/0064_agent_views_content_decode.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 66,
        description: "compress agent_cells bodies and intern usage JSON blobs",
        sql: include_str!("../migrations/0066_compress_cells_and_usage.sql"),
        configure: Some(maka_event_log::content::register_sql_functions),
        data: Some(cells::migrate_v66::migrate_compress_cells_and_usage),
    },
    maka_event_log::migration::Migration {
        version: 67,
        description: "index live catalog runs for active child lookups",
        sql: include_str!("../migrations/0067_catalog_live_runs_index.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 68,
        description: "retire session recap storage and configuration field",
        sql: include_str!("../migrations/0068_retire_session_recap.sql"),
        configure: None,
        data: Some(retire_session_recap),
    },
    maka_event_log::migration::Migration {
        version: 69,
        description: "index agent_facts by (run, sequence) for cursor inspection",
        sql: include_str!("../migrations/0069_agent_facts_run_sequence_index.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 70,
        description: "index local message and checkpoint handoff admissions by session",
        sql: include_str!("../migrations/0070_message_backend_index.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 71,
        description: "remove memory hidden-span, archive taint, and cross-run replay restriction schema",
        sql: include_str!("../migrations/0071_remove_memory_read_walls.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 73,
        description: "cross-Root Room delivery and receipts",
        sql: include_str!("../migrations/0073_cross_root_rooms.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 74,
        description: "cross-Root outbox per-root backoff, completion state, and remote member titles",
        sql: include_str!("../migrations/0074_cross_root_room_upgrade.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 75,
        description: "migrate persisted appliedPreset snapshots to appliedRole",
        sql: include_str!("../migrations/0075_agent_roles.sql"),
        configure: None,
        data: Some(migrate_applied_preset_to_role),
    },
    maka_event_log::migration::Migration::sql(
        76,
        "durable automatic memory coverage and requests",
        include_str!("../migrations/0076_automatic_memory.sql"),
    ),
    maka_event_log::migration::Migration {
        version: 78,
        description: "promote existing external agent sessions to danger_full_access",
        sql: include_str!("../migrations/0078_external_agent_full_access.sql"),
        configure: None,
        data: Some(migrate_external_agent_full_access),
    },
    maka_event_log::migration::Migration {
        version: 80,
        description: "pause legacy Deno script automations after moving scripts to Code Mode",
        sql: include_str!("../migrations/0080_automation_script_codemode.sql"),
        configure: None,
        data: Some(migrate_legacy_script_automations),
    },
    maka_event_log::migration::Migration {
        version: 83,
        description: "user-defined conversation groups and 1-to-1 session memberships",
        sql: include_str!("../migrations/0083_session_groups.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 86,
        description: "rewrite retired not_your_worker send receipts and room delivery reasons",
        sql: include_str!("../migrations/0086_remove_not_your_worker.sql"),
        configure: Some(maka_event_log::content::register_sql_functions),
        data: Some(migrate_remove_not_your_worker),
    },
    maka_event_log::migration::Migration {
        version: 87,
        description: "archive quiescent unarchived descendants of archived Bot sessions",
        sql: include_str!("../migrations/0087_archive_former_bot_descendants.sql"),
        configure: None,
        data: Some(migrate_archive_former_bot_descendants),
    },
    maka_event_log::migration::Migration {
        version: 88,
        description: "reclaim ephemeral step-preparation FrozenPrompt blobs on terminated runs",
        sql: include_str!("../migrations/0088_reclaim_ephemeral_prompts.sql"),
        configure: Some(maka_event_log::content::register_sql_functions),
        data: Some(ephemeral_prompts::migrate_reclaim_all_terminated),
    },
    maka_event_log::migration::Migration {
        version: 89,
        description: "compress agent_recall_messages payloads and compact FTS5 gram tokens",
        sql: include_str!("../migrations/0089_compress_recall_store.sql"),
        configure: Some(maka_event_log::content::register_sql_functions),
        data: Some(recall::migrate_v89::run),
    },
    maka_event_log::migration::Migration {
        version: 90,
        description: "drop redundant indexes and compress agent_tools and agent_attempts",
        sql: include_str!("../migrations/0090_normalize_runtime_storage.sql"),
        configure: Some(maka_event_log::content::register_sql_functions),
        data: Some(migrate_v90::migrate_normalize_runtime_storage),
    },
    maka_event_log::migration::Migration {
        version: 92,
        description: "add cold session archives and decouple catalog/recall message sequence FKs",
        sql: include_str!("../migrations/0092_cold_session_archives.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 93,
        description: "restore agent_session_history namespace_id and run FK indexes",
        sql: include_str!("../migrations/0093_restore_session_history_namespace_index.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 95,
        description: "narrow agent_catalog_revision triggers to catalog projection tables",
        sql: include_str!("../migrations/0095_narrow_catalog_revision_triggers.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 96,
        description: "upgrade legacy file-kind audio and video artifact records in place",
        sql: include_str!("../migrations/0096_artifact_media_kinds.sql"),
        configure: Some(maka_event_log::content::register_sql_functions),
        data: Some(migrate_v96::migrate_artifact_media_kinds),
    },
    maka_event_log::migration::Migration {
        version: 98,
        description: "discard unresolved memory candidates and update automatic extraction receipts",
        sql: include_str!("../migrations/0098_retire_pending_memories.sql"),
        configure: None,
        data: None,
    },
    maka_event_log::migration::Migration {
        version: 100,
        description: "add catalog sort activity projection and split message revision triggers",
        sql: include_str!("../migrations/0100_catalog_sort_projection.sql"),
        configure: Some(maka_event_log::content::register_sql_functions),
        data: Some(cold_archive::backfill_archived_catalog_activity),
    },
    maka_event_log::migration::Migration::sql(
        101,
        "retire computer approvals and migrate tool selections",
        include_str!("../migrations/0101_computer_capabilities.sql"),
    )
    .with_configure(maka_event_log::content::register_sql_functions)
    .with_data(migrate_v101::migrate),
    maka_event_log::migration::Migration::sql(
        102,
        "room invitations and guest memberships",
        include_str!("../migrations/0102_room_invites.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        103,
        "room wake delivery and reply landmarks",
        include_str!("../migrations/0103_room_wakes.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        104,
        "rename default active bot session titles to Baka",
        include_str!("../migrations/0104_rename_bot_session_title.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        105,
        "project Recall transcript visibility for live messages",
        include_str!("../migrations/0105_recall_transcript_visibility.sql"),
    )
    .with_data(recall::index::migrate_transcript_visibility),
    maka_event_log::migration::Migration::sql(
        106,
        "index Recall conversations and words by message",
        include_str!("../migrations/0106_recall_message_index.sql"),
    )
    .with_data(recall::backfill::initialize),
    maka_event_log::migration::Migration::sql(
        107,
        "project Recall tool results and cut-consistent stage intervals",
        include_str!("../migrations/0107_recall_tool_stages.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        108,
        "schedule non-blocking repack of sparse Recall blocks",
        include_str!("../migrations/0108_recall_repack_zombie_blocks.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        109,
        "store per-room display name overrides for owner, local, and remote members",
        include_str!("../migrations/0109_room_member_display_name.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        110,
        "store content-addressed custom avatar references for Room participants",
        include_str!("../migrations/0110_room_member_avatars.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        111,
        "mount Room spaces and separate guest actors from membership",
        include_str!("../migrations/0111_room_spaces.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        112,
        "index Recall user origins for chat history",
        include_str!("../migrations/0112_recall_user_origin.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        114,
        "replace legacy scoped memory tables with Baka Memory v2",
        include_str!("../migrations/0114_baka_memory_v2.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        115,
        "rename bot to baka",
        include_str!("../migrations/0115_rename_bot_to_baka.sql"),
    )
    .with_configure(maka_event_log::content::register_sql_functions)
    .with_data(migrate_v115::migrate),
    maka_event_log::migration::Migration::sql(
        116,
        "remove obsolete worker attribution from Baka outbox messages",
        include_str!("../migrations/0116_remove_outbox_worker_attribution.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        117,
        "retire reported Baka watches predating work items",
        include_str!("../migrations/0117_retire_reported_baka_watches.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        118,
        "archive retired Baka workers",
        include_str!("../migrations/0118_archive_retired_baka_workers.sql"),
    )
    .with_configure(maka_event_log::content::register_sql_functions)
    .with_data(migrate_v118::migrate),
    maka_event_log::migration::Migration::sql(
        119,
        "room agent membership and archive ownership",
        include_str!("../migrations/0119_room_agent_home.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        120,
        "remove work acceptance",
        include_str!("../migrations/0120_remove_work_acceptance.sql"),
    )
    .with_data(migrate_worker_reports),
    maka_event_log::migration::Migration::sql(
        121,
        "restore scheduled Baka workers and clear retired archive reports",
        include_str!("../migrations/0121_restore_scheduled_baka_workers.sql"),
    )
    .with_configure(maka_event_log::content::register_sql_functions)
    .with_data(migrate_v121::migrate),
    maka_event_log::migration::Migration::sql(
        122,
        "index agent_queue_items interrupted_run handoffs",
        include_str!("../migrations/0122_agent_queue_items_interrupted_run.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        123,
        "room default responder",
        include_str!("../migrations/0123_room_default_responder.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        124,
        "record the schedule that opened a conversation",
        include_str!("../migrations/0124_session_schedule_origin.sql"),
    )
    .with_data(migrate_v124::migrate),
    maka_event_log::migration::Migration::sql(
        125,
        "room notification mute",
        include_str!("../migrations/0125_room_muted.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        126,
        "room unread count projection",
        include_str!("../migrations/0126_room_unread_count.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        127,
        "realtime calls",
        include_str!("../migrations/0127_realtime_calls.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        128,
        "give a scheduled plan one seat in a Room",
        include_str!("../migrations/0128_room_plan_members.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        129,
        "retain explicitly detached Baka chats",
        include_str!("../migrations/0129_detached_baka_chats.sql"),
    )
    .with_data(migrate_v129::migrate),
    maka_event_log::migration::Migration::sql(
        130,
        "session starred replies",
        include_str!("../migrations/0130_starred_replies.sql"),
    ),
    maka_event_log::migration::Migration::sql(
        131,
        "segment cold archives and retain external content",
        include_str!("../migrations/0131_cold_archive_v2_generation_and_pins.sql"),
    )
    .with_data(cold_archive::migrate_v131),
];

fn migrate_worker_reports(c: &rusqlite::Connection) -> Result<(), maka_event_log::StoreError> {
    use maka_agent_facts::message::{finished_run_identity, worker_wake_identity};
    let mut watches = c.prepare(
        "SELECT w.key, substr(w.key,instr(w.key,'watch/')+6),
                w.value_json -> 'notified', b.value_json ->> 'sessionId'
         FROM plugin_data w JOIN plugin_data b
           ON b.package_id=w.package_id AND b.scope_id=w.scope_id
          AND b.key=substr(w.key,1,instr(w.key,'watch/')-1)||'baka'
         WHERE w.package_id='maka.baka' AND w.scope_id='profile'
           AND (w.key GLOB 'watch/*' OR w.key GLOB 'ma_*_watch/*')
           AND w.value_json ->> 'mode'='delegated' AND w.value_json ->> 'notified' IS NOT NULL
           AND b.value_json ->> 'sessionId' IS NOT NULL
           AND coalesce(w.value_json ->> '$.remote.snapshot.member.archived', 0)=0
           AND NOT EXISTS (SELECT 1 FROM session_control s
               WHERE s.id=substr(w.key,instr(w.key,'watch/')+6) AND s.archived=1)",
    )?;
    let mut resume = c.prepare(
        "UPDATE plugin_data SET value_json=json_set(value_json,'$.report','pending'),revision=revision+1
         WHERE package_id='maka.baka' AND scope_id='profile' AND key=?1
           AND EXISTS(SELECT 1 FROM agent_queue_items
                      WHERE session=?2 AND request IN (?3,?4)
                        AND (state='pending' OR accepted_run IS NOT NULL))"
    )?;
    let mut rows = watches.query([])?;
    while let Some(row) = rows.next()? {
        let worker: String = row.get(1)?;
        let run = serde_json::from_str(&row.get::<_, String>(2)?)?;
        resume.execute(rusqlite::params![
            row.get::<_, String>(0)?,
            row.get::<_, String>(3)?,
            worker_wake_identity(&worker, run),
            finished_run_identity(&worker, run)
        ])?;
    }
    Ok(())
}

fn v87_session_is_quiescent(
    c: &rusqlite::Connection,
    session: &str,
) -> Result<bool, maka_event_log::StoreError> {
    let busy: bool = c.prepare_cached(
        "SELECT
            EXISTS(SELECT 1 FROM agent_queue_items WHERE session=?1 AND state='pending')
            OR EXISTS(SELECT 1 FROM agent_runs WHERE session=?1 AND local=1 AND terminal IS NULL)
            OR EXISTS(SELECT 1 FROM agent_runs r WHERE r.session=?1 AND r.local=1 AND EXISTS(SELECT 1 FROM agent_attempts a WHERE a.run=r.run AND a.pending=1))
            OR EXISTS(SELECT 1 FROM agent_runs r WHERE r.session=?1 AND r.local=1 AND EXISTS(SELECT 1 FROM agent_tools t WHERE t.run=r.run AND t.pending=1))
            OR EXISTS(SELECT 1 FROM agent_runs r WHERE r.session=?1 AND r.local=1 AND json_extract(r.terminal,'$') IS NOT 'cancelled' AND EXISTS(SELECT 1 FROM agent_waits w WHERE w.run=r.run AND w.pending=1))
            OR EXISTS(SELECT 1 FROM agent_runs r WHERE r.session=?1 AND r.local=1 AND json_extract(r.external,'$.admitted')=1 AND (json_extract(r.external,'$.cleanup.kind') IS NOT 'confirmed' OR (json_extract(r.external,'$.closed') IS NULL AND json_extract(r.terminal,'$') IS NOT 'cancelled')))
            OR EXISTS(SELECT 1 FROM agent_runs r WHERE r.session=?1 AND r.local=1 AND EXISTS(SELECT 1 FROM agent_external_steering s WHERE s.run=r.run AND s.admitted_fact IS NULL))
            OR EXISTS(SELECT 1 FROM agent_runs r WHERE r.session=?1 AND r.local=1 AND EXISTS(SELECT 1 FROM agent_external_effects e WHERE e.run=r.run AND e.pending=1))
            OR EXISTS(SELECT 1 FROM agent_runs r WHERE r.session=?1 AND r.local=1 AND EXISTS(SELECT 1 FROM agent_external_publications p WHERE p.run=r.run AND NOT (json_extract(p.body,'$.admitted') IS NOT NULL AND json_extract(p.body,'$.settled') IS NOT NULL AND (json_extract(p.body,'$.admitted')=json_extract(p.body,'$.settled') OR (json_extract(p.body,'$.settled')+1=json_extract(p.body,'$.admitted') AND EXISTS(SELECT 1 FROM agent_external_publication_items pi WHERE pi.run=p.run AND pi.publication=p.publication AND pi.item_index=json_extract(p.body,'$.settled') AND json_extract(pi.body,'$.cleanup.kind')='confirmed'))))))
            OR EXISTS(SELECT 1 FROM agent_cells cell LEFT JOIN agent_runs r ON r.run=cell.run WHERE cell.session=?1 AND cell.pending=1 AND (cell.run IS NULL OR r.local=1))
            OR EXISTS(SELECT 1 FROM agent_cell_notifications n LEFT JOIN agent_runs r ON r.run=n.run WHERE n.session=?1 AND n.consumed_step IS NULL AND (n.run IS NULL OR (r.local=1 AND r.terminal IS NULL)))",
    )?
    .query_row(rusqlite::params![session], |r| r.get(0))?;
    Ok(!busy)
}

fn migrate_archive_former_bot_descendants(
    c: &rusqlite::Connection,
) -> Result<(), maka_event_log::StoreError> {
    use std::collections::BTreeSet;

    let mut bot_sessions: BTreeSet<(String, String)> = BTreeSet::new();
    let mut missing_former_keys: BTreeSet<String> = BTreeSet::new();
    let mut existing_former_keys: BTreeSet<String> = BTreeSet::new();

    {
        let mut stmt = c.prepare(
            "SELECT key, CASE WHEN key = 'bot' OR key LIKE '%_bot' THEN value_json ELSE NULL END
             FROM plugin_data
             WHERE package_id = 'maka.bot' AND scope_id = 'profile' AND value_json IS NOT NULL
               AND (key = 'bot' OR key LIKE '%_bot' OR instr(key, 'former/') > 0 OR instr(key, 'outbox/') > 0)",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            if let Some((prefix, session_id)) = key.split_once("former/") {
                if !session_id.is_empty() && session_id.starts_with(prefix) {
                    existing_former_keys.insert(key.clone());
                    bot_sessions.insert((prefix.to_owned(), session_id.to_owned()));
                }
            } else if let Some((prefix, rest)) = key.split_once("outbox/") {
                if let Some((session_id, _)) = rest.split_once('/')
                    && !session_id.is_empty()
                    && session_id.starts_with(prefix)
                {
                    bot_sessions.insert((prefix.to_owned(), session_id.to_owned()));
                    missing_former_keys.insert(format!("{prefix}former/{session_id}"));
                }
            } else if key == "bot" || key.ends_with("_bot") {
                let prefix = &key[..key.len() - "bot".len()];
                if let Some(value_json) = row.get::<_, Option<String>>(1)?
                    && let Ok(value) = serde_json::from_str::<serde_json::Value>(&value_json)
                    && let Some(session_id) =
                        value.get("sessionId").and_then(serde_json::Value::as_str)
                    && !session_id.is_empty()
                    && session_id.starts_with(prefix)
                {
                    bot_sessions.insert((prefix.to_owned(), session_id.to_owned()));
                    missing_former_keys.insert(format!("{prefix}former/{session_id}"));
                }
            }
        }
    }

    let mut insert_former = c.prepare(
        "INSERT OR IGNORE INTO plugin_data (package_id, scope_id, key, revision, value_json)
         VALUES ('maka.bot', 'profile', ?1, 1, '{}')",
    )?;
    for former_key in missing_former_keys {
        if !existing_former_keys.contains(&former_key) {
            insert_former.execute(rusqlite::params![former_key])?;
        }
    }
    drop(insert_former);

    let mut archived_check = c.prepare(
        "SELECT EXISTS(
            SELECT 1 FROM session_control s
            JOIN session_creations r ON r.session_id = s.id AND r.ready = 1 AND r.visible = 1
            WHERE s.id = ?1 AND s.archived = 1
              AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id = s.id AND d.remove_session = 1)
        )",
    )?;
    let mut candidates: BTreeSet<String> = BTreeSet::new();
    for (prefix, bot_id) in &bot_sessions {
        let is_archived_bot: bool =
            archived_check.query_row(rusqlite::params![bot_id], |r| r.get(0))?;
        if is_archived_bot {
            for descendant in unarchived_descendants_in_tx(c, prefix, bot_id)? {
                candidates.insert(descendant);
            }
        }
    }
    drop(archived_check);

    let mut update = c.prepare(
        "UPDATE session_control
         SET archived = 1, revision = revision + 1
         WHERE id = ?1 AND archived = 0 AND revision < 9007199254740991",
    )?;
    let mut archived_any = false;
    for session_id in candidates {
        if v87_session_is_quiescent(c, &session_id)? {
            let changed = update.execute(rusqlite::params![session_id])?;
            archived_any |= changed > 0;
        }
    }
    drop(update);

    if archived_any {
        c.execute(
            "UPDATE session_catalog_revision SET revision = revision + 1 WHERE singleton = 1",
            [],
        )?;
    }
    Ok(())
}

fn migrate_remove_not_your_worker(
    c: &rusqlite::Connection,
) -> Result<(), maka_event_log::StoreError> {
    let mut select = c.prepare(
        "SELECT owner, session, message, body_json FROM agent_room_messages
         WHERE instr(body_json, 'agent_not_your_worker') > 0",
    )?;
    let rows: Vec<(String, String, String, String)> = select
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    drop(select);
    let mut update = c.prepare(
        "UPDATE agent_room_messages SET body_json = ?1
         WHERE owner = ?2 AND session = ?3 AND message = ?4",
    )?;
    for (owner, session, message, raw) in rows {
        let mut body: serde_json::Value = serde_json::from_str(&raw)?;
        let mut changed = false;
        if let Some(deliveries) = body
            .get_mut("deliveries")
            .and_then(serde_json::Value::as_array_mut)
        {
            for delivery in deliveries {
                if delivery.get("kind").and_then(serde_json::Value::as_str) == Some("rejected")
                    && delivery.get("reason").and_then(serde_json::Value::as_str)
                        == Some("agent_not_your_worker")
                    && let Some(map) = delivery.as_object_mut()
                {
                    map.insert(
                        "reason".into(),
                        serde_json::Value::String("agent_session_unavailable".into()),
                    );
                    changed = true;
                }
            }
        }
        if changed {
            update.execute(rusqlite::params![
                serde_json::to_string(&body)?,
                owner,
                session,
                message
            ])?;
        }
    }
    drop(update);

    let has_ops: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='application_operations')",
        [],
        |row| row.get(0),
    )?;
    if has_ops {
        use rusqlite::OptionalExtension;
        use std::collections::HashMap;

        #[derive(serde::Deserialize)]
        struct OpContractHeader {
            name: Option<String>,
        }
        #[derive(serde::Deserialize)]
        struct OpRequestHeader {
            method: Option<String>,
            contract: Option<OpContractHeader>,
        }

        let has_req_enc: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('application_operations') WHERE name = 'request_encoding')",
            [],
            |row| row.get(0),
        )?;
        let has_content_enc = maka_event_log::content::has_encoding_column(c)?;
        let op_sql = if has_req_enc {
            "SELECT deployment, namespace, operation, request_json, request_encoding, outcome_content_id
             FROM application_operations
             WHERE outcome_content_id IS NOT NULL
               AND json_extract(outcome_json, '$.kind') = 'returned'"
        } else {
            "SELECT deployment, namespace, operation, request_json, 0, outcome_content_id
             FROM application_operations
             WHERE outcome_content_id IS NOT NULL
               AND json_extract(outcome_json, '$.kind') = 'returned'"
        };
        let content_sql = if has_content_enc {
            "SELECT maka_content_bytes(payload, encoding) FROM contents WHERE id = ?1"
        } else {
            "SELECT payload FROM contents WHERE id = ?1"
        };

        let mut outcome_cache: HashMap<i64, Option<(String, Vec<u8>)>> = HashMap::new();
        let mut ops_to_update: Vec<(String, String, String, i64)> = Vec::new();
        {
            let mut op_select = c.prepare(op_sql)?;
            let mut content_select = c.prepare(content_sql)?;
            let mut rows = op_select.query([])?;
            while let Some(row) = rows.next()? {
                let req_enc: i64 = row.get(4)?;
                let request_json =
                    maka_event_log::content::decode_inline_text(row.get_ref(3)?, req_enc)?;
                let Ok(header) = serde_json::from_str::<OpRequestHeader>(&request_json) else {
                    continue;
                };
                let is_agent_send =
                    matches!(header.method.as_deref(), Some("send" | "sessionSend"))
                        && header
                            .contract
                            .as_ref()
                            .and_then(|contract| contract.name.as_deref())
                            == Some("maka.agent.Agent");
                if !is_agent_send {
                    continue;
                }
                let outcome_content_id: i64 = row.get(5)?;
                let needs_rewrite = match outcome_cache.get(&outcome_content_id) {
                    Some(entry) => entry.is_some(),
                    None => {
                        let replacement = content_select
                            .query_row([outcome_content_id], |r| r.get::<_, Vec<u8>>(0))
                            .optional()?
                            .and_then(|outcome_bytes| {
                                let mut outcome =
                                    serde_json::from_slice::<serde_json::Value>(&outcome_bytes)
                                        .ok()?;
                                let is_not_your_worker =
                                    outcome.get("kind").and_then(serde_json::Value::as_str)
                                        == Some("success")
                                        && outcome
                                            .pointer("/value/kind")
                                            .and_then(serde_json::Value::as_str)
                                            == Some("not_your_worker");
                                if !is_not_your_worker {
                                    return None;
                                }
                                let session_id = outcome
                                    .pointer("/value/sessionId")
                                    .and_then(serde_json::Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned();
                                outcome["value"] = serde_json::json!({
                                    "kind": "rejected",
                                    "sessionId": session_id,
                                    "reason": "turn_stopped",
                                    "skills": null,
                                });
                                let new_bytes = serde_json::to_vec(&outcome).ok()?;
                                let digest = {
                                    use sha2::Digest;
                                    format!(
                                        "sha256:{}",
                                        hex::encode(sha2::Sha256::digest(&new_bytes))
                                    )
                                };
                                Some((digest, new_bytes))
                            });
                        let matched = replacement.is_some();
                        outcome_cache.insert(outcome_content_id, replacement);
                        matched
                    }
                };
                if needs_rewrite {
                    ops_to_update.push((row.get(0)?, row.get(1)?, row.get(2)?, outcome_content_id));
                }
            }
        }

        if !ops_to_update.is_empty() {
            let mut rewritten_ids: HashMap<i64, i64> = HashMap::new();
            for (old_id, replacement) in outcome_cache {
                if let Some((digest, new_bytes)) = replacement {
                    let new_id = maka_event_log::content::put(c, &digest, &new_bytes)?;
                    rewritten_ids.insert(old_id, new_id);
                }
            }
            let mut op_update = c.prepare(
                "UPDATE application_operations SET outcome_content_id = ?1
                 WHERE deployment = ?2 AND namespace = ?3 AND operation = ?4",
            )?;
            for (deployment, namespace, operation, old_content_id) in ops_to_update {
                op_update.execute(rusqlite::params![
                    rewritten_ids[&old_content_id],
                    deployment,
                    namespace,
                    operation
                ])?;
            }
        }
    }
    Ok(())
}

fn strip_agent_recaps(value: &mut serde_json::Value) -> bool {
    let mut changed = false;
    match value {
        serde_json::Value::Object(map) => {
            let is_agent = map
                .get("package")
                .and_then(|p| p.get("id"))
                .and_then(serde_json::Value::as_str)
                == Some("maka.agent");
            if is_agent
                && let Some(values) = map
                    .get_mut("configuration")
                    .and_then(|c| c.get_mut("values"))
                    .and_then(serde_json::Value::as_object_mut)
                && values.remove("recaps").is_some()
            {
                changed = true;
            }
            if let Some(overrides) = map
                .get_mut("overrides")
                .and_then(serde_json::Value::as_array_mut)
            {
                for item in overrides {
                    if let Some(obj) = item.as_object_mut() {
                        if let Some(cfg) = obj
                            .get_mut("configuration")
                            .and_then(serde_json::Value::as_object_mut)
                            && cfg.remove("recaps").is_some()
                        {
                            changed = true;
                        }
                        if let Some(fields) = obj
                            .get_mut("configurationFields")
                            .and_then(serde_json::Value::as_array_mut)
                        {
                            let before = fields.len();
                            fields.retain(|f| {
                                f.get("path")
                                    .and_then(serde_json::Value::as_array)
                                    .and_then(|p| p.first())
                                    .and_then(serde_json::Value::as_str)
                                    != Some("recaps")
                            });
                            if fields.len() != before {
                                changed = true;
                            }
                        }
                    }
                }
            }
            for child in map.values_mut() {
                changed |= strip_agent_recaps(child);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                changed |= strip_agent_recaps(item);
            }
        }
        _ => {}
    }
    changed
}

fn retire_session_recap(c: &rusqlite::Connection) -> Result<(), maka_event_log::StoreError> {
    let mut stmt = c.prepare(
        r#"SELECT deployment, revision, input_json FROM application_sources WHERE instr(input_json, '"recaps"') > 0"#,
    )?;
    let rows: Vec<(String, i64, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    drop(stmt);
    let mut update = c.prepare(
        "UPDATE application_sources SET input_json = ?1 WHERE deployment = ?2 AND revision = ?3",
    )?;
    for (deployment, revision, raw) in rows {
        let mut parsed: serde_json::Value = serde_json::from_str(&raw)?;
        if strip_agent_recaps(&mut parsed) {
            let updated = serde_json::to_string(&parsed)?;
            update.execute(rusqlite::params![updated, deployment, revision])?;
        }
    }
    Ok(())
}

fn role_slug_from_name(name: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = true;
    for ch in name.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            slug.push(lower);
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 48 {
            break;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if !slug.is_empty()
        && slug
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        return slug;
    }
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in name.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("role-{hash:08x}")
}

fn migrate_applied_preset_to_role(
    c: &rusqlite::Connection,
) -> Result<(), maka_event_log::StoreError> {
    let mut stmt = c.prepare(
        r#"SELECT id, configuration FROM session_control WHERE instr(configuration, '"appliedPreset"') > 0"#,
    )?;
    let rows: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    drop(stmt);
    let mut update = c.prepare("UPDATE session_control SET configuration = ?1 WHERE id = ?2")?;
    for (id, raw) in rows {
        let mut parsed: serde_json::Value = serde_json::from_str(&raw)?;
        let Some(obj) = parsed.as_object_mut() else {
            continue;
        };
        let Some(legacy) = obj.remove("appliedPreset") else {
            continue;
        };
        if let Some(preset) = legacy.as_object() {
            let name = preset
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Role")
                .to_owned();
            let instruction = preset
                .get("instruction")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_owned();
            let backend = preset
                .get("model")
                .and_then(serde_json::Value::as_object)
                .and_then(|model| {
                    let connection_id = model.get("connectionId")?.as_str()?;
                    let model_id = model.get("modelId")?.as_str()?;
                    let mut map = serde_json::Map::new();
                    map.insert("kind".into(), serde_json::Value::String("model".into()));
                    map.insert(
                        "connectionId".into(),
                        serde_json::Value::String(connection_id.into()),
                    );
                    map.insert("modelId".into(), serde_json::Value::String(model_id.into()));
                    if let Some(tier) = model.get("serviceTier").filter(|v| !v.is_null()) {
                        map.insert("serviceTier".into(), tier.clone());
                    }
                    if let Some(thinking) = preset.get("thinkingLevel").filter(|v| !v.is_null()) {
                        map.insert("thinkingLevel".into(), thinking.clone());
                    }
                    Some(serde_json::Value::Object(map))
                });
            let mut role = serde_json::Map::new();
            role.insert(
                "slug".into(),
                serde_json::Value::String(role_slug_from_name(&name)),
            );
            role.insert("name".into(), serde_json::Value::String(name));
            role.insert(
                "description".into(),
                serde_json::Value::String(String::new()),
            );
            role.insert("instruction".into(), serde_json::Value::String(instruction));
            if let Some(backend) = backend {
                role.insert("backend".into(), backend);
            }
            role.insert(
                "permissions".into(),
                serde_json::Value::String("inherit".into()),
            );
            role.insert("workspace".into(), serde_json::Value::String("same".into()));
            role.insert("skills".into(), serde_json::Value::Array(Vec::new()));
            obj.insert("appliedRole".into(), serde_json::Value::Object(role));
        }
        let updated = serde_json::to_string(&parsed)?;
        update.execute(rusqlite::params![updated, id])?;
    }
    Ok(())
}

fn migrate_external_agent_full_access(
    c: &rusqlite::Connection,
) -> Result<(), maka_event_log::StoreError> {
    let mut cross_root_stmt = c.prepare(
        "SELECT DISTINCT json_extract(receipt_json, '$.session.id')
         FROM agent_cross_root_inbox
         WHERE json_extract(receipt_json, '$.session.id') IS NOT NULL",
    )?;
    let cross_root_sessions: std::collections::HashSet<String> = cross_root_stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<_, _>>()?;
    drop(cross_root_stmt);

    let mut stmt = c.prepare(
        r#"SELECT id, configuration FROM session_control WHERE instr(configuration, '"external"') > 0"#,
    )?;
    let rows: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    drop(stmt);
    let mut update = c.prepare("UPDATE session_control SET configuration = ?1 WHERE id = ?2")?;
    for (id, raw) in rows {
        if cross_root_sessions.contains(&id) {
            continue;
        }
        let mut parsed: serde_json::Value = serde_json::from_str(&raw)?;
        let Some(obj) = parsed.as_object_mut() else {
            continue;
        };
        let is_external = obj
            .get("backend")
            .and_then(serde_json::Value::as_object)
            .is_some_and(|backend| {
                backend.get("kind").and_then(serde_json::Value::as_str) == Some("executor")
                    && backend
                        .get("selection")
                        .and_then(serde_json::Value::as_object)
                        .is_some_and(|sel| {
                            sel.get("executor").and_then(serde_json::Value::as_str)
                                == Some("external")
                                && sel
                                    .get("settings")
                                    .and_then(serde_json::Value::as_object)
                                    .and_then(|settings| settings.get("runtime"))
                                    .and_then(serde_json::Value::as_str)
                                    .is_some_and(|runtime| !runtime.is_empty())
                        })
            });
        if !is_external {
            continue;
        }
        // Never escalate child sessions derived from another agent session.
        if obj
            .get("parentSessionId")
            .is_some_and(|value| !value.is_null())
        {
            continue;
        }
        // Respect explicit declarative role narrowing (read_only / workspace_write).
        let role_narrowed = obj
            .get("appliedRole")
            .and_then(serde_json::Value::as_object)
            .and_then(|role| role.get("permissions"))
            .and_then(serde_json::Value::as_str)
            .is_some_and(|perm| perm != "inherit");
        if role_narrowed {
            continue;
        }
        // Only upgrade legacy workspace_write sessions; preserve read_only sessions
        // that may have been explicitly narrowed via RPC or CLI metadata calls.
        let Some(previous_access) = obj
            .get("permissions")
            .and_then(serde_json::Value::as_object)
            .and_then(|perms| perms.get("access"))
            .and_then(serde_json::Value::as_str)
            .filter(|access| *access == "workspace_write")
            .map(str::to_owned)
        else {
            continue;
        };
        let next_boundary = obj
            .get("boundary_revision")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
            .checked_add(1)
            .filter(|revision| *revision <= maka_agent_facts::interaction::MAX_SAFE_INTEGER)
            .ok_or_else(|| {
                maka_event_log::StoreError::InvalidTransition(
                    "permission boundary revision exhausted".into(),
                )
            })?;
        if let Some(perms) = obj
            .get_mut("permissions")
            .and_then(serde_json::Value::as_object_mut)
        {
            perms.insert(
                "access".into(),
                serde_json::Value::String("danger_full_access".into()),
            );
        }
        obj.entry("nativeAccessBeforeExternal".to_owned())
            .or_insert_with(|| serde_json::Value::String(previous_access));
        obj.insert("boundary_revision".into(), serde_json::json!(next_boundary));
        let updated = serde_json::to_string(&parsed)?;
        update.execute(rusqlite::params![updated, id])?;
    }
    Ok(())
}

const LEGACY_SCRIPT_PAUSED_NOTICE: &str =
    "Script automations now run in Code Mode. Update this script and resume it.";

fn migrate_legacy_script_automations(
    c: &rusqlite::Connection,
) -> Result<(), maka_event_log::StoreError> {
    let mut stmt = c.prepare(
        "SELECT scope_id, key, value_json
         FROM plugin_data
         WHERE package_id = 'maka.agent.scheduler'
           AND value_json IS NOT NULL
           AND json_extract(value_json, '$.task.schedule.kind') = 'script'",
    )?;
    let rows: Vec<(String, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    drop(stmt);

    let mut update = c.prepare(
        "UPDATE plugin_data
         SET value_json = ?1, revision = revision + 1
         WHERE package_id = 'maka.agent.scheduler' AND scope_id = ?2 AND key = ?3",
    )?;
    let mut clear_ready = c.prepare(
        "UPDATE plugin_data
         SET value_json = NULL, revision = revision + 1
         WHERE package_id = 'maka.agent.scheduler' AND scope_id = ?1 AND key = ?2",
    )?;
    let mut affected_ready_keys = std::collections::BTreeSet::new();

    for (scope_id, key, raw) in rows {
        let mut parsed: serde_json::Value = serde_json::from_str(&raw)?;
        let Some(task) = parsed
            .get_mut("task")
            .and_then(serde_json::Value::as_object_mut)
        else {
            continue;
        };
        let Some(task_id) = task
            .get("id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
        else {
            continue;
        };
        // Storage prefixes logical keys with `{instance_prefix}` (e.g. `ma_<sha256>_`).
        let suffix = format!("task:{task_id}");
        let Some(prefix) = key.strip_suffix(&suffix).map(str::to_owned) else {
            continue;
        };
        if task.get("status").and_then(serde_json::Value::as_str) != Some("active") {
            continue;
        }
        task.insert("status".into(), serde_json::Value::String("paused".into()));
        task.insert(
            "lastError".into(),
            serde_json::Value::String(LEGACY_SCRIPT_PAUSED_NOTICE.into()),
        );
        let updated = serde_json::to_string(&parsed)?;
        update.execute(rusqlite::params![updated, &scope_id, &key])?;
        affected_ready_keys.insert((scope_id, format!("{prefix}ready")));
    }
    for (scope_id, ready_key) in affected_ready_keys {
        clear_ready.execute(rusqlite::params![scope_id, ready_key])?;
    }
    Ok(())
}
