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

#[path = "fixtures/pdf_bridge.rs"]
mod pdf_bridge;
#[path = "fixtures/table_pointer.rs"]
mod table_pointer;

#[path = "workbench_ui/baka_realtime_call_text.rs"]
mod baka_realtime_call_text;
#[path = "workbench_ui/baka_realtime_settings.rs"]
mod baka_realtime_settings;
#[path = "workbench_ui/baka_root_quick_terminal.rs"]
mod baka_root_quick_terminal;
#[path = "workbench_ui/baka_workbench.rs"]
mod baka_workbench;
#[path = "workbench_ui/body_image_gallery.rs"]
mod body_image_gallery;
#[path = "workbench_ui/builtin_local_models_ui.rs"]
mod builtin_local_models_ui;
#[path = "workbench_ui/channel_settings_hub.rs"]
mod channel_settings_hub;
#[path = "workbench_ui/compact_stage_image_preview.rs"]
mod compact_stage_image_preview;
#[path = "workbench_ui/composer_paste.rs"]
mod composer_paste;
#[path = "workbench_ui/composer_selection.rs"]
mod composer_selection;
#[path = "workbench_ui/composer_todo_bar.rs"]
mod composer_todo_bar;
#[path = "workbench_ui/computer_stage_tuck.rs"]
mod computer_stage_tuck;
#[path = "workbench_ui/cross_root_message_row.rs"]
mod cross_root_message_row;
#[path = "workbench_ui/csv_table_viewer.rs"]
mod csv_table_viewer;
#[path = "workbench_ui/desktop_restart_menus.rs"]
mod desktop_restart_menus;
#[path = "workbench_ui/dictation_polish_undo.rs"]
mod dictation_polish_undo;
#[path = "workbench_ui/dictation_settings_page.rs"]
mod dictation_settings_page;
#[path = "workbench_ui/docx_document_viewer.rs"]
mod docx_document_viewer;
#[path = "workbench_ui/frontend_list_parse.rs"]
mod frontend_list_parse;
#[path = "workbench_ui/gpu_canvas_e2e.rs"]
mod gpu_canvas_e2e;
#[path = "workbench_ui/hold_dictation.rs"]
mod hold_dictation;
#[path = "workbench_ui/import_settings.rs"]
mod import_settings;
#[path = "workbench_ui/interaction_human_handover.rs"]
mod interaction_human_handover;
#[path = "workbench_ui/interaction_permission_scope.rs"]
mod interaction_permission_scope;
#[path = "workbench_ui/interaction_question_stepper.rs"]
mod interaction_question_stepper;
#[path = "workbench_ui/maka_ui_gallery.rs"]
mod maka_ui_gallery;
#[path = "workbench_ui/maka_ui_patterns.rs"]
mod maka_ui_patterns;
#[path = "workbench_ui/maka_ui_pr10_migration.rs"]
mod maka_ui_pr10_migration;
#[path = "workbench_ui/maka_ui_pr11_migration.rs"]
mod maka_ui_pr11_migration;
#[path = "workbench_ui/maka_ui_pr12_migration.rs"]
mod maka_ui_pr12_migration;
#[path = "workbench_ui/maka_ui_pr13_migration.rs"]
mod maka_ui_pr13_migration;
#[path = "workbench_ui/maka_ui_pr14_migration.rs"]
mod maka_ui_pr14_migration;
#[path = "workbench_ui/maka_ui_pr15_migration.rs"]
mod maka_ui_pr15_migration;
#[path = "workbench_ui/maka_ui_pr5_migration.rs"]
mod maka_ui_pr5_migration;
#[path = "workbench_ui/maka_ui_pr6_migration.rs"]
mod maka_ui_pr6_migration;
#[path = "workbench_ui/maka_ui_pr7_migration.rs"]
mod maka_ui_pr7_migration;
#[path = "workbench_ui/maka_ui_pr8_migration.rs"]
mod maka_ui_pr8_migration;
#[path = "workbench_ui/maka_ui_pr9_migration.rs"]
mod maka_ui_pr9_migration;
#[path = "workbench_ui/maka_ui_provider.rs"]
mod maka_ui_provider;
#[path = "workbench_ui/markdown_file_editor_tables.rs"]
mod markdown_file_editor_tables;
#[path = "workbench_ui/markdown_image_layout.rs"]
mod markdown_image_layout;
#[path = "workbench_ui/memory_tool_cards.rs"]
mod memory_tool_cards;
#[path = "workbench_ui/model_share_ui.rs"]
mod model_share_ui;
#[path = "workbench_ui/notes_plugin_bundle_load.rs"]
mod notes_plugin_bundle_load;
#[path = "workbench_ui/panel_toggle_symmetry.rs"]
mod panel_toggle_symmetry;
#[path = "workbench_ui/pdf_viewer.rs"]
mod pdf_viewer;
#[path = "workbench_ui/permission_settings_copy_path.rs"]
mod permission_settings_copy_path;
#[path = "workbench_ui/plugin_hot_swap.rs"]
mod plugin_hot_swap;
#[path = "workbench_ui/project_mcp_consent.rs"]
mod project_mcp_consent;
#[path = "workbench_ui/prompt_dialogs.rs"]
mod prompt_dialogs;
#[path = "workbench_ui/quick_launcher_split_layout.rs"]
mod quick_launcher_split_layout;
#[path = "workbench_ui/quick_settings_navigation.rs"]
mod quick_settings_navigation;
#[path = "workbench_ui/rich_input_height.rs"]
mod rich_input_height;
#[path = "workbench_ui/role_scheduled_tool_cards.rs"]
mod role_scheduled_tool_cards;
#[path = "workbench_ui/room_composer_delivery.rs"]
mod room_composer_delivery;
#[path = "workbench_ui/room_find_recycle.rs"]
mod room_find_recycle;
#[path = "workbench_ui/room_join.rs"]
mod room_join;
#[path = "workbench_ui/room_non_first_page.rs"]
mod room_non_first_page;
#[path = "workbench_ui/room_plugin_surface.rs"]
mod room_plugin_surface;
#[path = "workbench_ui/room_space_escape.rs"]
mod room_space_escape;
#[path = "workbench_ui/room_switch_perf.rs"]
mod room_switch_perf;
#[path = "workbench_ui/runtime_snapshot_tool_cards.rs"]
mod runtime_snapshot_tool_cards;
#[path = "workbench_ui/session_inspector_changes.rs"]
mod session_inspector_changes;
#[path = "workbench_ui/settings_scroll_persistence.rs"]
mod settings_scroll_persistence;
#[path = "workbench_ui/spec_recovery_ui.rs"]
mod spec_recovery_ui;
#[path = "workbench_ui/spec_statusline_layout.rs"]
mod spec_statusline_layout;
#[path = "workbench_ui/spreadsheet_viewer.rs"]
mod spreadsheet_viewer;
#[path = "workbench_ui/stage_session_isolation.rs"]
mod stage_session_isolation;
#[path = "workbench_ui/storage_search_anchors.rs"]
mod storage_search_anchors;
#[path = "workbench_ui/storage_system_and_nav.rs"]
mod storage_system_and_nav;
#[path = "workbench_ui/stream_reveal.rs"]
mod stream_reveal;
#[path = "workbench_ui/terminal_sidebar.rs"]
mod terminal_sidebar;
#[path = "workbench_ui/unread_sync.rs"]
mod unread_sync;
#[path = "workbench_ui/video_view_card.rs"]
mod video_view_card;
