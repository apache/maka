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

#[path = "support/recall_corpus.rs"]
mod recall_corpus;

#[path = "state_integration/baka_memory_v2.rs"]
mod baka_memory_v2;
#[path = "state_integration/bot_landmarks.rs"]
mod bot_landmarks;
#[path = "state_integration/cold_archive.rs"]
mod cold_archive;
#[path = "state_integration/computer_migration.rs"]
mod computer_migration;
#[path = "state_integration/diagnostics_bootstrap.rs"]
mod diagnostics_bootstrap;
#[path = "state_integration/fork_snapshot.rs"]
mod fork_snapshot;
#[path = "state_integration/imported_context.rs"]
mod imported_context;
#[path = "state_integration/recall_differential.rs"]
mod recall_differential;
#[path = "state_integration/recall_head_divergence.rs"]
mod recall_head_divergence;
#[path = "state_integration/replay_plan_differential.rs"]
mod replay_plan_differential;
#[path = "state_integration/retirement_migration.rs"]
mod retirement_migration;
#[path = "state_integration/run_steering_refs.rs"]
mod run_steering_refs;
#[path = "state_integration/session_activity.rs"]
mod session_activity;
#[path = "state_integration/session_catalog.rs"]
mod session_catalog;
#[path = "state_integration/session_groups.rs"]
mod session_groups;
#[cfg(feature = "turso-amax")]
#[path = "state_integration/turso_amax.rs"]
mod turso_amax;
#[path = "state_integration/upgrade_compat.rs"]
mod upgrade_compat;
