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

//! Baka-exclusive personal memory RPC handlers, hot-tier snapshot caching, and `ManageMemory`.

use super::{CapturedRun, Owner, now};
use crate::contract::{
    LoadedMemoriesRead, ManageMemory, ManageMemoryAction, ManageMemoryListItem, ManageMemoryResult,
    MemoriesFilter, MemoriesRead, MemoryChange, MemoryCounts, MemoryRead, MemoryResult,
};
use maka_agent_facts::memory::{
    ActiveMemory, HOT_MEMORY_IDLE_REFRESH_MS, LoadedMemory, MemoryAdmission, MemoryPage,
    MemoryProjection, MemoryRecord, MemorySource, short_memory_id, utc_date_from_ms,
};
use maka_agent_state::memory::{
    CreateMemory, DeleteMemory, GetMemory, ListMemories, LoadHotMemorySnapshot, MemoryCountsState,
    MemoryFilter, ReadMemoryCounts, ReadMemoryMeta, UpdateMemory,
};
use maka_capabilities::call::Scope;
use std::sync::Arc;

const DEFAULT_MANAGE_LIST_LIMIT: usize = 30;
const MAX_MANAGE_LIST_LIMIT: usize = 50;
const MAX_EXPIRES_IN_DAYS: u32 = 3_650;
const MILLIS_PER_DAY: u64 = 86_400_000;

fn failed(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn memory_filter(value: MemoriesFilter) -> MemoryFilter {
    match value {
        MemoriesFilter::All => MemoryFilter::All,
        MemoriesFilter::Pinned => MemoryFilter::Pinned,
    }
}

fn format_local_date(ms: u64) -> String {
    i64::try_from(ms)
        .ok()
        .and_then(|value| jiff::Timestamp::from_millisecond(value).ok())
        .map(|ts| {
            let zoned = ts.to_zoned_datetime(jiff::tz::TimeZone::system());
            format!(
                "{:04}-{:02}-{:02}",
                zoned.year(),
                zoned.month(),
                zoned.day()
            )
        })
        .unwrap_or_else(|| utc_date_from_ms(ms))
}

fn parse_expires_date_local_end_of_day(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    let date: jiff::civil::Date = trimmed
        .parse()
        .map_err(|_| format!("expiresDate must be a valid YYYY-MM-DD date, got '{trimmed}'"))?;
    let dt = date.at(23, 59, 59, 999_000_000);
    let zoned = jiff::tz::TimeZone::system()
        .to_ambiguous_zoned_datetime(dt)
        .compatible()
        .map_err(|e| {
            format!("failed to resolve local timezone for expiresDate '{trimmed}': {e}")
        })?;
    let ms = zoned.timestamp().as_millisecond();
    u64::try_from(ms).map_err(|_| format!("expiresDate '{trimmed}' is before Unix epoch"))
}

pub(super) fn resolve_manage_expiry(
    expires_in_days: Option<u32>,
    expires_date: Option<&str>,
    now_ms: u64,
) -> Result<Option<u64>, String> {
    if expires_in_days.is_some() && expires_date.is_some() {
        return Err("expiresInDays and expiresDate are mutually exclusive".into());
    }
    if let Some(days) = expires_in_days {
        if days == 0 || days > MAX_EXPIRES_IN_DAYS {
            return Err(format!(
                "expiresInDays must be between 1 and {MAX_EXPIRES_IN_DAYS}"
            ));
        }
        return Ok(Some(
            now_ms.saturating_add(u64::from(days).saturating_mul(MILLIS_PER_DAY)),
        ));
    }
    if let Some(date) = expires_date {
        return Ok(Some(parse_expires_date_local_end_of_day(date)?));
    }
    Ok(None)
}

fn to_contract_counts(counts: MemoryCountsState) -> MemoryCounts {
    MemoryCounts {
        pinned: counts.pinned,
        max_pinned: counts.max_pinned,
        hot: counts.hot,
        total: counts.total,
    }
}

fn record_to_active_local(record: &MemoryRecord) -> ActiveMemory {
    ActiveMemory {
        id: record.id.clone(),
        content: record.content.clone(),
        pinned: record.pinned,
        created_at: record.created_at,
        expires_at: record.expires_at,
        created_date: Some(format_local_date(record.created_at)),
        expires_date: record.expires_at.map(format_local_date),
    }
}

pub(super) fn projection_from_snapshot(
    snapshot: maka_agent_state::memory::HotMemorySnapshot,
    policy_epoch: u64,
    now_ms: u64,
) -> MemoryProjection {
    let entries: Vec<ActiveMemory> = snapshot
        .records
        .iter()
        .map(record_to_active_local)
        .collect();
    MemoryProjection {
        entries,
        data_version: snapshot.meta.data_version,
        force_refresh_epoch: snapshot.meta.force_refresh_epoch,
        memory_policy_epoch: policy_epoch,
        captured_at: now_ms,
        last_used_at: now_ms,
        earliest_expiry: snapshot.earliest_expiry,
    }
}

impl Owner {
    pub(crate) fn is_baka_memory_session(&self, session_id: &str) -> bool {
        self.settings.baka && self.baka.is(session_id)
    }

    /// Whether `session_id` currently is or historically carried Baka memory context
    /// (active Baka, a restored former Baka, or a fork/revision inheriting Baka history).
    pub(super) async fn has_baka_memory_history(&self, session_id: &str) -> Result<bool, String> {
        if !self.settings.baka {
            return Ok(false);
        }
        self.baka.load().await.map_err(|error| error.to_string())?;
        self.inherits_baka_history(session_id).await
    }

    pub(super) async fn memory_policy_with_epoch(&self) -> Result<(bool, bool, u64), String> {
        let (snapshot, epoch) = self
            .configuration
            .runtime_policy_with_memory_epoch()
            .await
            .map_err(|_| "agent_configuration_unavailable".to_owned())?;
        let read_enabled =
            snapshot.policy.memory.enabled && snapshot.policy.memory.agent_read_enabled;
        let write_enabled = snapshot.policy.memory.enabled;
        Ok((read_enabled, write_enabled, epoch))
    }

    pub(super) async fn memory_read_enabled(&self) -> Result<bool, String> {
        Ok(self.memory_policy_with_epoch().await?.0)
    }

    pub(super) async fn memory_write_enabled(&self) -> Result<bool, String> {
        Ok(self.memory_policy_with_epoch().await?.1)
    }

    /// Captures or reuses a frozen hot-tier memory snapshot for a Baka Run.
    /// Set `consume_external_refresh = false` during send preflight so the queued Run
    /// admission consumes the external compaction refresh marker once it freezes `RunSpec`.
    pub(super) async fn capture_baka_memory_projection(
        &self,
        session_id: &str,
        force_refresh: bool,
        consume_external_refresh: bool,
    ) -> Result<Option<Arc<MemoryProjection>>, String> {
        if !self.is_baka_memory_session(session_id) {
            return Ok(None);
        }
        let (read_enabled, _, policy_epoch) = self.memory_policy_with_epoch().await?;
        if !read_enabled {
            return Ok(None);
        }
        let writer = self.store.data_writer().map_err(failed)?;
        let now_ms = now();
        let external_cliff_refresh = if let Some(refresh) = self.executors.memory_refresh() {
            if consume_external_refresh {
                refresh.take(session_id).await
            } else {
                refresh.peek(session_id).await
            }
        } else {
            false
        };
        let force_refresh = force_refresh || external_cliff_refresh;

        if !force_refresh
            && let Some(latest) = self.latest_session_run(session_id).await?
            && latest.baseline.is_none()
            && latest.spec.memory_admission == MemoryAdmission::Enabled
            && let Some(prev_ref) = &latest.spec.memory_projection
            && let Ok(mut prev) = self
                .run_content::<MemoryProjection>(latest.run, prev_ref)
                .await
        {
            let meta = writer.query(ReadMemoryMeta).await.map_err(failed)?;
            let last_activity = if prev.last_used_at > 0 {
                prev.last_used_at
            } else {
                prev.captured_at
            };
            let force_changed = prev.force_refresh_epoch != meta.force_refresh_epoch
                || prev.memory_policy_epoch != policy_epoch;
            let expired = prev.earliest_expiry.is_some_and(|exp| exp <= now_ms);
            let idle_stale = now_ms.saturating_sub(last_activity) >= HOT_MEMORY_IDLE_REFRESH_MS
                && prev.data_version != meta.data_version;
            if !force_changed && !expired && !idle_stale {
                prev.last_used_at = now_ms;
                return Ok(Some(Arc::new(prev)));
            }
        }

        let snapshot = writer
            .query(LoadHotMemorySnapshot { now_ms })
            .await
            .map_err(failed)?;
        Ok(Some(Arc::new(projection_from_snapshot(
            snapshot,
            policy_epoch,
            now_ms,
        ))))
    }

    pub(super) fn check_pinned_model(&self, basis: &CapturedRun) -> Result<(), String> {
        let Some(memory) = basis.memory.as_deref() else {
            return Ok(());
        };
        if memory.entries.is_empty() {
            return Ok(());
        }
        let Some(model) = &basis.model else {
            return Ok(());
        };
        memory.check_admitted_window(model.input_limit, basis.behavior.as_ref(), 0)
    }

    pub(crate) async fn loaded_memories(
        &self,
        input: LoadedMemoriesRead,
        scope: &Scope,
    ) -> Result<Vec<LoadedMemory>, String> {
        if scope.identity.agent().is_some() {
            return Err(failed("loadedMemories is unavailable to agents"));
        }
        let frontier = self.durable.frontier(input.run_id).await.map_err(failed)?;
        if frontier.spec.session_id != input.session_id {
            return Err(failed("Run does not belong to session"));
        }
        if let Some(baseline_ref) = &frontier.baseline
            && let Ok(bytes) = self
                .durable
                .content(input.run_id, baseline_ref.clone())
                .await
            && let Ok(compacted) =
                serde_json::from_slice::<maka_agent_facts::context::CompactedContext>(&bytes)
            && let Some(projection) = compacted.memory_projection
        {
            return Ok(projection.loaded());
        }
        let Some(reference) = &frontier.spec.memory_projection else {
            return Ok(Vec::new());
        };
        let bytes = self
            .durable
            .content(input.run_id, reference.clone())
            .await
            .map_err(failed)?;
        let projection: MemoryProjection = serde_json::from_slice(&bytes).map_err(failed)?;
        Ok(projection.loaded())
    }

    pub(crate) async fn memories(
        &self,
        input: MemoriesRead,
        scope: &Scope,
    ) -> Result<MemoryPage, String> {
        if let Some(execution) = scope.identity.agent() {
            if !self.is_baka_memory_session(&execution.session_id) {
                return Err(failed("Baka memory is unavailable to non-Baka sessions"));
            }
            if self.is_run_memory_excluded(execution.run_id).await? {
                return Err(failed(
                    "Baka memory is unavailable in Rooms and non-DM group chats",
                ));
            }
            if !self.memory_read_enabled().await? {
                return Err(failed("Baka memory reading is disabled"));
            }
        }
        let writer = self.store.data_writer().map_err(failed)?;
        let limit = input.limit.map_or(50, |value| value as usize).clamp(1, 200);
        writer
            .query(ListMemories {
                filter: memory_filter(input.filter),
                query: input.query,
                include_expired: input.include_expired,
                now_ms: now(),
                offset: input.offset,
                limit,
            })
            .await
            .map_err(failed)
    }

    pub(crate) async fn memory(
        &self,
        input: MemoryRead,
        scope: &Scope,
    ) -> Result<Option<MemoryRecord>, String> {
        if let Some(execution) = scope.identity.agent()
            && (!self.is_baka_memory_session(&execution.session_id)
                || self.is_run_memory_excluded(execution.run_id).await?
                || !self.memory_read_enabled().await?)
        {
            return Err(failed("Baka memory reading is unavailable"));
        }
        let writer = self.store.data_writer().map_err(failed)?;
        writer
            .query(GetMemory { id: input.id })
            .await
            .map_err(failed)
    }

    /// UI Settings mutation path: creates/edits as `source = 'user'` and always bumps `force_refresh_epoch`.
    pub(crate) async fn change_memory(
        &self,
        input: MemoryChange,
        scope: &Scope,
    ) -> Result<MemoryResult, String> {
        if scope.identity.agent().is_some() {
            return Err(failed(
                "changeMemory is a user settings endpoint; agents must use ManageMemory",
            ));
        }
        let writer = self.store.data_writer().map_err(failed)?;
        let now_ms = now();
        match input {
            MemoryChange::Create {
                content,
                pinned,
                expires_at,
            } => {
                let (memory, _) = writer
                    .write(CreateMemory {
                        content,
                        pinned,
                        source: MemorySource::User,
                        source_session_id: None,
                        source_message_id: None,
                        expires_at,
                        now_ms,
                        bump_force_refresh: true,
                        include_pinned_list_in_error: true,
                    })
                    .await
                    .map_err(failed)?;
                Ok(MemoryResult::Saved { memory })
            }
            MemoryChange::Update {
                id,
                content,
                pinned,
                expires_at,
                clear_expires_at,
            } => {
                let expires_patch = if clear_expires_at {
                    Some(None)
                } else {
                    expires_at.map(Some)
                };
                match writer
                    .write(UpdateMemory {
                        id: id.clone(),
                        content,
                        pinned,
                        expires_at: expires_patch,
                        source: MemorySource::User,
                        now_ms,
                        force_refresh: Some(true),
                        include_pinned_list_in_error: true,
                    })
                    .await
                    .map_err(failed)?
                {
                    Some((memory, _)) => Ok(MemoryResult::Saved { memory }),
                    None => Ok(MemoryResult::NotFound { id }),
                }
            }
            MemoryChange::Delete { id } => match writer
                .write(DeleteMemory {
                    id: id.clone(),
                    now_ms,
                })
                .await
                .map_err(failed)?
            {
                Some((deleted_id, _)) => Ok(MemoryResult::Deleted { id: deleted_id }),
                None => Ok(MemoryResult::NotFound { id }),
            },
        }
    }

    pub(super) async fn is_run_memory_excluded(
        &self,
        run_id: maka_agent_facts::durable::RunId,
    ) -> Result<bool, String> {
        let frontier = self.durable.frontier(run_id).await.map_err(failed)?;
        Ok(frontier.spec.memory_admission == MemoryAdmission::Excluded)
    }

    async fn require_manage_memory_access<'a>(
        &self,
        scope: &'a Scope,
    ) -> Result<&'a maka_agent_facts::durable::ExecutionIdentity, String> {
        let execution = scope
            .identity
            .agent()
            .ok_or_else(|| failed("ManageMemory is an agent tool exclusive to Baka"))?;
        if !self.is_baka_memory_session(&execution.session_id) {
            return Err(failed("ManageMemory is exclusive to Baka"));
        }
        if self.is_run_memory_excluded(execution.run_id).await? {
            return Err(failed(
                "ManageMemory is unavailable in Rooms and non-DM group chats",
            ));
        }
        Ok(execution)
    }

    pub(crate) async fn manage_memory_list(
        &self,
        input: maka_agent_api::contract::ManageMemoryList,
        scope: &Scope,
    ) -> Result<ManageMemoryResult, String> {
        self.require_manage_memory_access(scope).await?;
        if !self.memory_read_enabled().await? {
            return Err(failed("Baka memory reading is disabled"));
        }
        let writer = self.store.data_writer().map_err(failed)?;
        let now_ms = now();
        let limit = input
            .limit
            .map_or(DEFAULT_MANAGE_LIST_LIMIT, |v| v as usize)
            .clamp(1, MAX_MANAGE_LIST_LIMIT);
        let page = writer
            .query(ListMemories {
                filter: if input.pinned_only {
                    MemoryFilter::Pinned
                } else {
                    MemoryFilter::All
                },
                query: input.query,
                include_expired: false,
                now_ms,
                offset: 0,
                limit,
            })
            .await
            .map_err(failed)?;
        let counts = writer
            .query(ReadMemoryCounts { now_ms })
            .await
            .map_err(failed)?;
        let entries = page
            .entries
            .into_iter()
            .map(|r| ManageMemoryListItem {
                id: short_memory_id(&r.id),
                content: r.content,
                pinned: r.pinned,
                source: r.source,
                created_at: r.created_at,
                expires_at: r.expires_at,
            })
            .collect();
        Ok(ManageMemoryResult {
            ok: true,
            id: None,
            pinned: None,
            expires_at: None,
            counts: to_contract_counts(counts),
            entries: Some(entries),
        })
    }

    /// Agent tool `ManageMemory` (Baka-exclusive, blocked in Rooms and non-DM group chats).
    pub(crate) async fn manage_memory(
        &self,
        input: ManageMemory,
        scope: &Scope,
    ) -> Result<ManageMemoryResult, String> {
        if matches!(input.action, ManageMemoryAction::List) {
            return self
                .manage_memory_list(
                    maka_agent_api::contract::ManageMemoryList {
                        pinned_only: input.pinned_only,
                        query: input.query,
                        limit: input.limit,
                    },
                    scope,
                )
                .await;
        }
        let execution = self.require_manage_memory_access(scope).await?;
        let writer = self.store.data_writer().map_err(failed)?;
        let now_ms = now();

        match input.action {
            ManageMemoryAction::List => unreachable!("handled above"),
            ManageMemoryAction::Add => {
                let (read_enabled, write_enabled, _) = self.memory_policy_with_epoch().await?;
                if !write_enabled {
                    return Err(failed("Baka memory is disabled"));
                }
                let content = input
                    .content
                    .ok_or_else(|| failed("ManageMemory add requires content"))?;
                let expires_at = resolve_manage_expiry(
                    input.expires_in_days,
                    input.expires_date.as_deref(),
                    now_ms,
                )?;
                let (memory, counts) = writer
                    .write(CreateMemory {
                        content,
                        pinned: input.pinned.unwrap_or(false),
                        source: MemorySource::Baka,
                        source_session_id: Some(execution.session_id.clone()),
                        source_message_id: None,
                        expires_at,
                        now_ms,
                        bump_force_refresh: false,
                        include_pinned_list_in_error: read_enabled,
                    })
                    .await
                    .map_err(failed)?;
                Ok(ManageMemoryResult {
                    ok: true,
                    id: Some(short_memory_id(&memory.id)),
                    pinned: Some(memory.pinned),
                    expires_at: memory.expires_at,
                    counts: to_contract_counts(counts),
                    entries: None,
                })
            }
            ManageMemoryAction::Update => {
                let (read_enabled, write_enabled, _) = self.memory_policy_with_epoch().await?;
                if !write_enabled {
                    return Err(failed("Baka memory is disabled"));
                }
                let id = input
                    .id
                    .ok_or_else(|| failed("ManageMemory update requires id"))?;
                if input.clear_expiry
                    && (input.expires_in_days.is_some() || input.expires_date.is_some())
                {
                    return Err(failed(
                        "clearExpiry cannot be combined with expiresInDays or expiresDate",
                    ));
                }
                let expires_patch = if input.clear_expiry {
                    Some(None)
                } else {
                    resolve_manage_expiry(
                        input.expires_in_days,
                        input.expires_date.as_deref(),
                        now_ms,
                    )?
                    .map(Some)
                };
                match writer
                    .write(UpdateMemory {
                        id: id.clone(),
                        content: input.content,
                        pinned: input.pinned,
                        expires_at: expires_patch,
                        source: MemorySource::Baka,
                        now_ms,
                        force_refresh: None,
                        include_pinned_list_in_error: read_enabled,
                    })
                    .await
                    .map_err(failed)?
                {
                    Some((memory, counts)) => Ok(ManageMemoryResult {
                        ok: true,
                        id: Some(short_memory_id(&memory.id)),
                        pinned: Some(memory.pinned),
                        expires_at: memory.expires_at,
                        counts: to_contract_counts(counts),
                        entries: None,
                    }),
                    None => Err(failed(format!("memory not found: {id}"))),
                }
            }
            ManageMemoryAction::Delete => {
                if !self.memory_write_enabled().await? {
                    return Err(failed("Baka memory is disabled"));
                }
                let id = input
                    .id
                    .ok_or_else(|| failed("ManageMemory delete requires id"))?;
                match writer
                    .write(DeleteMemory {
                        id: id.clone(),
                        now_ms,
                    })
                    .await
                    .map_err(failed)?
                {
                    Some((deleted_id, counts)) => Ok(ManageMemoryResult {
                        ok: true,
                        id: Some(short_memory_id(&deleted_id)),
                        pinned: None,
                        expires_at: None,
                        counts: to_contract_counts(counts),
                        entries: None,
                    }),
                    None => Err(failed(format!("memory not found: {id}"))),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner::settings_test_support::*;
    use maka_agent_facts::configuration::policy::{MemoryPolicy, RuntimePolicyMutationResult};
    use maka_agent_facts::memory::{ACTIVE_MEMORIES_HEADER, MAX_PINNED_MEMORIES};
    use maka_mock_ai::{FinishReason, TurnPlan, Usage};
    use serde_json::{Value, json};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::sync::Mutex;

    async fn enable_memory(fx: &Boundary) {
        let rev = fx.policy().await.revision;
        assert!(matches!(
            fx.config
                .set_memory(
                    rev,
                    MemoryPolicy {
                        enabled: true,
                        agent_read_enabled: true,
                    },
                )
                .await
                .expect("set memory"),
            RuntimePolicyMutationResult::Committed { .. }
        ));
    }

    async fn open_baka(fx: &Boundary) -> String {
        fx.mutate(
            "openBaka",
            json!({ "workspace": { "kind": "directory", "path": fx.ws_path } }),
        )
        .await["sessionId"]
            .as_str()
            .expect("baka session id")
            .to_owned()
    }

    async fn send_and_wait(fx: &Boundary, session: &str, payload: Value) -> String {
        let sent = fx.send(session, payload).await;
        fx.wait_done(session, &sent).await;
        fx.wait_idle(session).await;
        fx.query("observe", json!({ "sessionId": session })).await["latestRunId"]
            .as_str()
            .expect("latestRunId")
            .to_owned()
    }

    fn first_memory_block(raw_body: &Value) -> Option<String> {
        raw_body["messages"]
            .as_array()?
            .iter()
            .filter_map(|m| m["content"].as_str())
            .find(|text| text.starts_with(ACTIVE_MEMORIES_HEADER))
            .map(str::to_owned)
    }

    #[test]
    fn resolve_manage_expiry_handles_days_dates_and_rejections() {
        let now_ms = 1_766_700_000_000u64;
        assert_eq!(resolve_manage_expiry(None, None, now_ms).unwrap(), None);
        assert_eq!(
            resolve_manage_expiry(Some(7), None, now_ms).unwrap(),
            Some(now_ms + 7 * 86_400_000)
        );
        assert!(resolve_manage_expiry(Some(0), None, now_ms).is_err());
        assert!(resolve_manage_expiry(Some(3_651), None, now_ms).is_err());
        assert!(resolve_manage_expiry(Some(3), Some("2027-01-03"), now_ms).is_err());
        assert!(resolve_manage_expiry(None, Some("2027-02-30"), now_ms).is_err());

        let date_ms = resolve_manage_expiry(None, Some("2027-01-03"), now_ms)
            .unwrap()
            .expect("valid local end-of-day ms");
        assert_eq!(format_local_date(date_ms), "2027-01-03");
    }

    #[test]
    fn snapshot_reuse_predicates_cover_force_expiry_and_60min_idle() {
        let now_ms = 1_766_700_000_000u64;
        let prev = MemoryProjection {
            entries: vec![],
            data_version: 5,
            force_refresh_epoch: 2,
            memory_policy_epoch: 1,
            captured_at: now_ms - 120 * 60 * 1000,
            last_used_at: now_ms - 10 * 60 * 1000,
            earliest_expiry: Some(now_ms + 60_000),
        };
        let needs_refresh = |p: &MemoryProjection,
                             cur_data_ver: u64,
                             cur_force: u64,
                             cur_policy: u64,
                             t: u64|
         -> bool {
            let last_activity = if p.last_used_at > 0 {
                p.last_used_at
            } else {
                p.captured_at
            };
            let force_changed =
                p.force_refresh_epoch != cur_force || p.memory_policy_epoch != cur_policy;
            let expired = p.earliest_expiry.is_some_and(|exp| exp <= t);
            let idle_stale = t.saturating_sub(last_activity) >= HOT_MEMORY_IDLE_REFRESH_MS
                && p.data_version != cur_data_ver;
            force_changed || expired || idle_stale
        };
        // Warm turn (10min idle) even with data_version bumped -> REUSE!
        assert!(!needs_refresh(&prev, 6, 2, 1, now_ms));
        // force_refresh_epoch changed -> REFRESH!
        assert!(needs_refresh(&prev, 6, 3, 1, now_ms));
        // memory_policy_epoch changed -> REFRESH!
        assert!(needs_refresh(&prev, 5, 2, 2, now_ms));
        // earliest_expiry reached -> REFRESH!
        assert!(needs_refresh(&prev, 5, 2, 1, now_ms + 60_000));
        // 60min idle + same data_version -> REUSE!
        let idle_now = prev.last_used_at + HOT_MEMORY_IDLE_REFRESH_MS;
        let no_expiry = MemoryProjection {
            earliest_expiry: None,
            ..prev.clone()
        };
        assert!(!needs_refresh(&no_expiry, 5, 2, 1, idle_now));
        // 60min idle + changed data_version -> REFRESH!
        assert!(needs_refresh(&no_expiry, 6, 2, 1, idle_now));
    }

    #[tokio::test]
    async fn hot_tier_freezes_prompt_cache_and_refreshes_on_force_mutations() {
        let captured = Arc::new(Mutex::new(Vec::<Value>::new()));
        let captured_clone = Arc::clone(&captured);
        let manage_step = Arc::new(AtomicUsize::new(0));
        let manage_step_clone = Arc::clone(&manage_step);

        let mock = mock_ai(Arc::new(Script::default()), move |_, req, n| {
            let captured = Arc::clone(&captured_clone);
            let manage_step = Arc::clone(&manage_step_clone);
            async move {
                captured.lock().await.push(req.raw_body.clone());
                let last = last_user(&req);
                if last.contains("remember-via-tool") && tools_after_last_user(&req) == 0 {
                    manage_step.fetch_add(1, Ordering::SeqCst);
                    return tool_call(
                        format!("mm-add-{n}"),
                        "ManageMemory",
                        json!({
                            "action": "add",
                            "content": "Baka added note: prefers dark mode in IDE",
                            "expiresDate": "2027-01-03"
                        }),
                    );
                }
                if last.contains("list-via-tool") && tools_after_last_user(&req) == 0 {
                    return tool_call(
                        format!("mm-list-{n}"),
                        "ManageMemory",
                        json!({ "action": "list", "query": "dark mode" }),
                    );
                }
                Some(
                    TurnPlan::new()
                        .with_response_id(format!("baka-reply-{n}"))
                        .push_text("OK")
                        .with_usage(Usage::new(40, 12))
                        .finish(FinishReason::Stop),
                )
            }
        })
        .await;

        let fx = Boundary::open(mock, true).await;
        assert_eq!(
            fx.policy().await.policy.memory,
            MemoryPolicy {
                enabled: true,
                agent_read_enabled: true,
            },
            "Baka memory must be enabled by default"
        );

        let pinned = fx
            .mutate(
                "changeMemory",
                json!({
                    "kind": "create",
                    "content": "Core rule: reply directly without boilerplate",
                    "pinned": true
                }),
            )
            .await;
        assert_eq!(pinned["kind"], "saved", "{pinned}");
        assert_eq!(pinned["memory"]["source"], "user");
        let pinned_id = pinned["memory"]["id"].as_str().unwrap().to_owned();
        let pinned_short = short_memory_id(&pinned_id);

        let baka = open_baka(&fx).await;

        // Turn 1: Baka runs ManageMemory(add) -> bumps data_version ONLY (not force_refresh_epoch).
        let run1 = send_and_wait(
            &fx,
            &baka,
            json!({ "message": "remember-via-tool", "backend": fx.backend() }),
        )
        .await;
        assert_eq!(manage_step.load(Ordering::SeqCst), 1);

        let loaded1 = fx
            .query(
                "loadedMemories",
                json!({ "sessionId": baka, "runId": run1 }),
            )
            .await;
        assert_eq!(loaded1.as_array().unwrap().len(), 1);
        assert_eq!(loaded1[0]["kind"], "pinned");

        // Verify Turn 1 rendered active memory block with short ID + pinned tag.
        let reqs_after_t1 = captured.lock().await.clone();
        let block1 = first_memory_block(&reqs_after_t1[0]).expect("active memory block in turn 1");
        assert!(block1.contains(&pinned_short), "missing short id: {block1}");
        assert!(block1.contains("| pinned] Core rule: reply directly without boilerplate"));

        // Verify the ManageMemory(add) entry was saved as source='baka'.
        let listed_after_add = fx
            .query(
                "memories",
                json!({ "filter": "all", "query": "dark mode", "includeExpired": false }),
            )
            .await;
        assert_eq!(listed_after_add["total"], 1);
        assert_eq!(listed_after_add["entries"][0]["source"], "baka");
        let added_id = listed_after_add["entries"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned();

        // Turn 2 (warm chat): ManageMemory(add) did NOT bump force_refresh_epoch,
        // so the frozen hot-tier block MUST remain byte-identical (Prompt Cache hit!).
        let _run2 = send_and_wait(
            &fx,
            &baka,
            json!({ "message": "list-via-tool", "backend": fx.backend() }),
        )
        .await;
        let reqs_after_t2 = captured.lock().await.clone();
        let turn2_first_req = reqs_after_t2
            .iter()
            .find(|body| {
                body["messages"].as_array().into_iter().flatten().any(|m| {
                    m["content"]
                        .as_str()
                        .is_some_and(|c| c.contains("list-via-tool"))
                })
            })
            .expect("turn 2 request");
        let block2 = first_memory_block(turn2_first_req).expect("active memory block in turn 2");
        assert_eq!(
            block1, block2,
            "warm turn after ManageMemory(add) must keep exact byte-identical memory prefix"
        );

        // UI edit on the Baka-created memory promotes source -> 'user' AND bumps force_refresh_epoch.
        let promoted = fx
            .mutate(
                "changeMemory",
                json!({
                    "kind": "update",
                    "id": short_memory_id(&added_id),
                    "content": "User edited: prefers dark mode with JetBrains Mono"
                }),
            )
            .await;
        assert_eq!(promoted["kind"], "saved", "{promoted}");
        assert_eq!(promoted["memory"]["source"], "user");

        // Turn 3: force_refresh_epoch changed -> snapshot MUST refresh immediately!
        let run3 = send_and_wait(
            &fx,
            &baka,
            json!({ "message": "check refreshed memories", "backend": fx.backend() }),
        )
        .await;
        let loaded3 = fx
            .query(
                "loadedMemories",
                json!({ "sessionId": baka, "runId": run3 }),
            )
            .await;
        assert_eq!(loaded3.as_array().unwrap().len(), 2);
        let reqs_after_t3 = captured.lock().await.clone();
        let block3 = first_memory_block(reqs_after_t3.last().unwrap())
            .expect("active memory block in turn 3");
        assert!(block3.contains("User edited: prefers dark mode with JetBrains Mono"));
        assert!(block3.contains("| exp:2027-01-03]"));

        // Verify Baka compaction prompt instructs not to copy active memories.
        let cp = fx
            .query("compactionPrompt", json!({ "sessionId": baka }))
            .await;
        let cp_text = cp["defaultCompactionPrompt"].as_str().unwrap_or("");
        assert!(
            cp_text.contains("Baka active memories"),
            "Baka compaction prompt should reference Baka active memories: {cp_text}"
        );
    }

    #[tokio::test]
    async fn ordinary_chat_worker_child_room_and_fork_are_hard_isolated() {
        let non_baka_reqs = Arc::new(Mutex::new(Vec::<Value>::new()));
        let non_baka_clone = Arc::clone(&non_baka_reqs);

        let mock = mock_ai(Arc::new(Script::default()), move |_, req, n| {
            let non_baka_reqs = Arc::clone(&non_baka_clone);
            async move {
                if last_user(&req).contains("spawn-baka-worker") && tools_after_last_user(&req) == 0
                {
                    return tool_call(
                        format!("spawn-worker-{n}"),
                        "SessionCreate",
                        json!({
                            "title": "Baka Worker Child",
                            "labels": [],
                            "tools": ["SessionSend"]
                        }),
                    );
                }
                if !req.tools.iter().any(|t| t.name == "SendUser") {
                    non_baka_reqs.lock().await.push(req.raw_body.clone());
                }
                Some(
                    TurnPlan::new()
                        .with_response_id(format!("reply-{n}"))
                        .push_text("Done.")
                        .with_usage(Usage::new(20, 8))
                        .finish(FinishReason::Stop),
                )
            }
        })
        .await;

        let fx = Boundary::open(mock, true).await;
        enable_memory(&fx).await;

        fx.mutate(
            "changeMemory",
            json!({
                "kind": "create",
                "content": "PRIVATE_BAKA_SECRET_MEMORY_TOKEN",
                "pinned": true
            }),
        )
        .await;

        // 1. Ordinary human session
        let ordinary = fx
            .mutate(
                "create",
                json!({
                    "title": "Ordinary Chat",
                    "automaticTitle": false,
                    "labels": [],
                    "workspace": { "kind": "directory", "path": fx.ws_path },
                    "backend": fx.backend()
                }),
            )
            .await["session"]["id"]
            .as_str()
            .expect("ordinary session id")
            .to_owned();
        let ordinary_run = send_and_wait(
            &fx,
            &ordinary,
            json!({ "message": "hello ordinary", "backend": fx.backend() }),
        )
        .await;
        let loaded_ord = fx
            .query(
                "loadedMemories",
                json!({ "sessionId": ordinary, "runId": ordinary_run }),
            )
            .await;
        assert_eq!(loaded_ord, json!([]));

        // 2. Baka spawns worker child; then fork Baka into ordinary session
        let baka = open_baka(&fx).await;
        let _baka_run = send_and_wait(
            &fx,
            &baka,
            json!({ "message": "spawn-baka-worker", "backend": fx.backend() }),
        )
        .await;

        let observed_baka = fx.query("observe", json!({ "sessionId": baka })).await;
        let baka_rev = observed_baka["session"]["revision"].as_u64().unwrap();
        let forked = fx
            .mutate(
                "fork",
                json!({
                    "sessionId": baka,
                    "expectedRevision": baka_rev,
                    "position": { "kind": "end" },
                    "title": "Forked ordinary chat",
                    "labels": [],
                    "side": false
                }),
            )
            .await["session"]["id"]
            .as_str()
            .expect("forked session id")
            .to_owned();
        let forked_run = send_and_wait(
            &fx,
            &forked,
            json!({ "message": "hello from forked ordinary", "backend": fx.backend() }),
        )
        .await;
        let loaded_fork = fx
            .query(
                "loadedMemories",
                json!({ "sessionId": forked, "runId": forked_run }),
            )
            .await;
        assert_eq!(loaded_fork, json!([]));

        // None of the non-Baka requests may contain the secret memory or ManageMemory tool
        for body in non_baka_reqs.lock().await.iter() {
            let serialized = body.to_string();
            assert!(
                !serialized.contains("PRIVATE_BAKA_SECRET_MEMORY_TOKEN"),
                "Baka memory leaked to non-Baka session: {serialized}"
            );
            assert!(
                !body["tools"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|t| t["function"]["name"] == "ManageMemory"),
                "ManageMemory tool leaked to non-Baka session"
            );
        }

        // Ordinary session compaction prompt does NOT include Baka active memories addendum
        let ord_cp = fx
            .query("compactionPrompt", json!({ "sessionId": ordinary }))
            .await;
        assert!(
            !ord_cp["defaultCompactionPrompt"]
                .as_str()
                .unwrap_or("")
                .contains("Baka active memories")
        );
    }

    #[tokio::test]
    async fn manage_memory_update_delete_and_pinned_cap_work_end_to_end() {
        let tool_results = Arc::new(Mutex::new(Vec::<String>::new()));
        let tool_results_clone = Arc::clone(&tool_results);

        let mock = mock_ai(Arc::new(Script::default()), move |_, req, n| {
            let tool_results = Arc::clone(&tool_results_clone);
            async move {
                // Capture tool results returned to model
                if let Some(msgs) = req.raw_body["messages"].as_array() {
                    for msg in msgs {
                        if msg["role"] == "tool"
                            && let Some(content) = msg["content"].as_str()
                        {
                            tool_results.lock().await.push(content.to_owned());
                        }
                    }
                }
                let last = last_user(&req);
                if last.contains("pin-21st") && tools_after_last_user(&req) == 0 {
                    return tool_call(
                        format!("mm-pin21-{n}"),
                        "ManageMemory",
                        json!({
                            "action": "add",
                            "content": "21st pinned should fail",
                            "pinned": true
                        }),
                    );
                }
                Some(
                    TurnPlan::new()
                        .with_response_id(format!("r-{n}"))
                        .push_text("Done")
                        .with_usage(Usage::new(20, 8))
                        .finish(FinishReason::Stop),
                )
            }
        })
        .await;

        let fx = Boundary::open(mock, true).await;
        enable_memory(&fx).await;

        for i in 0..MAX_PINNED_MEMORIES {
            let res = fx
                .mutate(
                    "changeMemory",
                    json!({
                        "kind": "create",
                        "content": format!("Pinned core fact #{i:02}"),
                        "pinned": true
                    }),
                )
                .await;
            assert_eq!(res["kind"], "saved", "{res}");
        }

        let baka = open_baka(&fx).await;
        let _ = send_and_wait(
            &fx,
            &baka,
            json!({ "message": "pin-21st", "backend": fx.backend() }),
        )
        .await;

        let results = tool_results.lock().await;
        assert!(
            results
                .iter()
                .any(|r| r.contains("max 20") && r.contains("Current pinned: [m_")),
            "expected pinned cap error with current pinned list, got: {results:?}"
        );
    }

    #[tokio::test]
    async fn room_origin_on_baka_and_non_dm_channel_are_hard_isolated() {
        let captured = Arc::new(Mutex::new(Vec::<Value>::new()));
        let captured_clone = Arc::clone(&captured);

        let mock = mock_ai(Arc::new(Script::default()), move |_, req, n| {
            let captured = Arc::clone(&captured_clone);
            async move {
                captured.lock().await.push(req.raw_body.clone());
                Some(
                    TurnPlan::new()
                        .with_response_id(format!("room-reply-{n}"))
                        .push_text("Room reply")
                        .with_usage(Usage::new(20, 8))
                        .finish(FinishReason::Stop),
                )
            }
        })
        .await;

        let fx = Boundary::open(mock, true).await;
        enable_memory(&fx).await;
        fx.mutate(
            "changeMemory",
            json!({
                "kind": "create",
                "content": "SUPER_PRIVATE_ROOM_SHOULD_NEVER_SEE",
                "pinned": true
            }),
        )
        .await;

        let baka = open_baka(&fx).await;
        // Prime Baka's remembered backend via one normal turn first.
        let _ = send_and_wait(
            &fx,
            &baka,
            json!({ "message": "warm up baka", "backend": fx.backend() }),
        )
        .await;
        assert!(
            captured
                .lock()
                .await
                .last()
                .unwrap()
                .to_string()
                .contains("SUPER_PRIVATE_ROOM_SHOULD_NEVER_SEE"),
            "normal Baka turn should see active memory"
        );
        captured.lock().await.clear();

        // Create a Room, add Baka as a member, and mention Baka from the Room.
        let room = fx
            .mutate(
                "create",
                json!({
                    "title": "Public Team Room",
                    "kind": "room",
                    "automaticTitle": false,
                    "labels": [],
                    "workspace": { "kind": "directory", "path": fx.ws_path }
                }),
            )
            .await;
        assert_eq!(room["kind"], "created", "{room}");
        let room_id = room["session"]["id"].as_str().unwrap().to_owned();
        let joined = fx
            .mutate(
                "roomManage",
                json!({
                    "sessionId": room_id,
                    "action": { "kind": "add_members", "memberSessionIds": [baka] }
                }),
            )
            .await;
        assert_eq!(joined["added"], json!([baka]), "{joined}");

        let _posted = fx
            .mutate(
                "send",
                json!({
                    "sessionId": room_id,
                    "message": "Hello Baka in public room",
                    "mentions": [baka]
                }),
            )
            .await;
        // Wait for the Room-triggered Baka Run to complete.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if !captured.lock().await.is_empty() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("room wake did not trigger Baka run");
        fx.wait_idle(&baka).await;

        let reqs = captured.lock().await;
        let room_req = reqs.last().expect("room wake request");
        // The Room-triggered Run must have zero ManageMemory tool and zero active memory block for that Run.
        let room_run_id = fx.query("observe", json!({ "sessionId": baka })).await["latestRunId"]
            .as_str()
            .expect("room run id")
            .to_owned();
        let loaded_room = fx
            .query(
                "loadedMemories",
                json!({ "sessionId": baka, "runId": room_run_id }),
            )
            .await;
        assert_eq!(
            loaded_room,
            json!([]),
            "Room wake Run must not load Baka memories: {loaded_room}"
        );
        assert!(
            !room_req["tools"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|t| t["function"]["name"] == "ManageMemory"),
            "ManageMemory tool must be removed during Room wake on Baka"
        );

        // Verify non-DM group channel check returns false (isolated) while DM returns true.
        assert!(!crate::owner::channels::is_direct_message_target(
            "telegram",
            "-1001234567890",
            "42",
            &json!({ "chatId": "-1001234567890", "chatType": "supergroup" }),
        ));
        assert!(crate::owner::channels::is_direct_message_target(
            "telegram",
            "42",
            "42",
            &json!({ "chatId": "42", "chatType": "private" }),
        ));
    }

    #[tokio::test]
    async fn manage_memory_update_delete_and_idle_expiry_refresh_behavior() {
        let tool_results = Arc::new(Mutex::new(Vec::<Value>::new()));
        let tool_results_clone = Arc::clone(&tool_results);

        let mock = mock_ai(Arc::new(Script::default()), move |_, req, n| {
            let tool_results = Arc::clone(&tool_results_clone);
            async move {
                if let Some(msgs) = req.raw_body["messages"].as_array() {
                    for msg in msgs {
                        if msg["role"] == "tool"
                            && let Some(content) = msg["content"].as_str()
                            && let Ok(parsed) = serde_json::from_str::<Value>(content)
                        {
                            tool_results.lock().await.push(parsed);
                        }
                    }
                }
                let last = crate::owner::settings_test_support::strip_user_message_id_header(
                    last_user(&req),
                );
                if last.starts_with("update:") && tools_after_last_user(&req) == 0 {
                    let short_id = last.trim_start_matches("update:").trim();
                    return tool_call(
                        format!("mm-upd-{n}"),
                        "ManageMemory",
                        json!({
                            "action": "update",
                            "id": short_id,
                            "content": "Updated via short ID",
                            "clearExpiry": true
                        }),
                    );
                }
                if last.starts_with("delete:") && tools_after_last_user(&req) == 0 {
                    let short_id = last.trim_start_matches("delete:").trim();
                    return tool_call(
                        format!("mm-del-{n}"),
                        "ManageMemory",
                        json!({
                            "action": "delete",
                            "id": short_id
                        }),
                    );
                }
                Some(
                    TurnPlan::new()
                        .with_response_id(format!("r-{n}"))
                        .push_text("OK")
                        .with_usage(Usage::new(20, 8))
                        .finish(FinishReason::Stop),
                )
            }
        })
        .await;

        let fx = Boundary::open(mock, true).await;
        enable_memory(&fx).await;

        let created = fx
            .mutate(
                "changeMemory",
                json!({
                    "kind": "create",
                    "content": "Initial temp fact",
                    "pinned": false,
                    "expiresAt": now() + 86_400_000 * 5
                }),
            )
            .await;
        let full_id = created["memory"]["id"].as_str().unwrap().to_owned();
        let short = short_memory_id(&full_id);

        let baka = open_baka(&fx).await;

        // Update via short ID + clearExpiry -> concise receipt (no content echoed) + force_refresh bumped
        let _ = send_and_wait(
            &fx,
            &baka,
            json!({ "message": format!("update:{short}"), "backend": fx.backend() }),
        )
        .await;

        let after_update = fx.query("memory", json!({ "id": short })).await;
        assert_eq!(after_update["content"], "Updated via short ID");
        assert!(after_update["expiresAt"].is_null());
        assert_eq!(after_update["source"], "baka");

        // Delete via short ID -> gone + concise receipt
        let _ = send_and_wait(
            &fx,
            &baka,
            json!({ "message": format!("delete:{short}"), "backend": fx.backend() }),
        )
        .await;
        let after_delete = fx.query("memory", json!({ "id": full_id })).await;
        assert!(after_delete.is_null());

        let receipts = tool_results.lock().await;
        assert!(
            receipts.iter().any(|v| v["ok"] == true
                && v["id"] == short
                && v.get("content").is_none()
                && v["counts"]["maxPinned"] == 20),
            "expected concise write receipt without content echo: {receipts:?}"
        );
    }

    #[test]
    fn external_executor_conversation_key_isolates_memory_excluded_runs() {
        assert_eq!(
            super::super::driver_executor::external_conversation_key(
                "baka_sess",
                true,
                MemoryAdmission::Enabled
            ),
            "baka_sess"
        );
        assert_eq!(
            super::super::driver_executor::external_conversation_key(
                "baka_sess",
                true,
                MemoryAdmission::Excluded
            ),
            "baka_sess:memory_excluded"
        );
        assert_eq!(
            super::super::driver_executor::external_conversation_key(
                "ordinary_sess",
                false,
                MemoryAdmission::Unknown
            ),
            "ordinary_sess"
        );
        assert_eq!(
            super::super::driver_executor::external_conversation_key(
                "ordinary_sess",
                false,
                MemoryAdmission::Excluded
            ),
            "ordinary_sess"
        );
    }

    #[tokio::test]
    async fn restored_former_baka_and_baka_fork_preserve_room_and_external_memory_isolation() {
        let mock = mock_ai(Arc::new(Script::default()), |_, _req, n| async move {
            Some(
                TurnPlan::new()
                    .with_response_id(format!("former-baka-{n}"))
                    .push_text("ok")
                    .with_usage(Usage::new(10, 4))
                    .finish(FinishReason::Stop),
            )
        })
        .await;

        let fx = Boundary::open(mock, true).await;

        // 1. Open Baka A, run a turn, then fork it into a branch inheriting Baka history.
        let baka_a = open_baka(&fx).await;
        let _ = send_and_wait(
            &fx,
            &baka_a,
            json!({ "message": "seed baka a", "backend": fx.backend() }),
        )
        .await;
        let observed_a = fx.query("observe", json!({ "sessionId": baka_a })).await;
        let rev_a = observed_a["session"]["revision"].as_u64().unwrap();
        let baka_fork = fx
            .mutate(
                "fork",
                json!({
                    "sessionId": baka_a,
                    "expectedRevision": rev_a,
                    "position": { "kind": "end" },
                    "title": "Forked from Baka A",
                    "labels": [],
                    "side": false
                }),
            )
            .await["session"]["id"]
            .as_str()
            .expect("forked session id")
            .to_owned();

        // 2. Archive Baka A, open replacement Baka B, then restore Baka A as an ordinary session.
        let archived_a = fx
            .mutate(
                "changeSession",
                json!({
                    "sessionId": baka_a,
                    "expectedRevision": rev_a,
                    "action": "archive"
                }),
            )
            .await;
        assert_eq!(archived_a["kind"], "changed", "{archived_a}");
        let baka_b = open_baka(&fx).await;
        assert_ne!(baka_b, baka_a);
        let restored_a = fx
            .mutate(
                "changeSession",
                json!({
                    "sessionId": baka_a,
                    "expectedRevision": archived_a["session"]["revision"],
                    "action": "restore"
                }),
            )
            .await;
        assert_eq!(restored_a["kind"], "changed", "{restored_a}");

        // 3. Create a pure ordinary session with no Baka history.
        let ordinary = fx
            .mutate(
                "create",
                json!({
                    "title": "Pure ordinary session",
                    "automaticTitle": false,
                    "labels": [],
                    "workspace": { "kind": "directory", "path": fx.ws_path }
                }),
            )
            .await["session"]["id"]
            .as_str()
            .expect("ordinary session id")
            .to_owned();
        let _ = send_and_wait(
            &fx,
            &ordinary,
            json!({ "message": "seed ordinary", "backend": fx.backend() }),
        )
        .await;

        // Restored former Baka and Baka fork are no longer active Baka, but still carry Baka history.
        assert!(!fx.owner.is_baka_memory_session(&baka_a));
        assert!(!fx.owner.is_baka_memory_session(&baka_fork));
        assert!(!fx.owner.is_baka_memory_session(&ordinary));
        let former_has_history = fx
            .owner
            .has_baka_memory_history(&baka_a)
            .await
            .expect("former baka history");
        let fork_has_history = fx
            .owner
            .has_baka_memory_history(&baka_fork)
            .await
            .expect("fork history");
        let ordinary_has_history = fx
            .owner
            .has_baka_memory_history(&ordinary)
            .await
            .expect("ordinary history");
        assert!(former_has_history);
        assert!(fork_has_history);
        assert!(!ordinary_has_history);

        // External conversation key splits on Excluded for restored former Baka & fork, not pure ordinary.
        assert_eq!(
            super::super::driver_executor::external_conversation_key(
                &baka_a,
                former_has_history,
                MemoryAdmission::Excluded,
            ),
            format!("{baka_a}:memory_excluded")
        );
        assert_eq!(
            super::super::driver_executor::external_conversation_key(
                &baka_fork,
                fork_has_history,
                MemoryAdmission::Excluded,
            ),
            format!("{baka_fork}:memory_excluded")
        );
        assert_eq!(
            super::super::driver_executor::external_conversation_key(
                &ordinary,
                ordinary_has_history,
                MemoryAdmission::Excluded,
            ),
            ordinary
        );

        // 4. Mention all three from a Room: restored former Baka and Baka fork must stay
        //    MemoryAdmission::Excluded (enforcing Queue + external history scrub), while pure
        //    ordinary stays unisolated.
        let room_id = fx
            .mutate(
                "create",
                json!({
                    "title": "Former Baka Isolation Room",
                    "kind": "room",
                    "automaticTitle": false,
                    "labels": [],
                    "workspace": { "kind": "directory", "path": fx.ws_path }
                }),
            )
            .await["session"]["id"]
            .as_str()
            .expect("room id")
            .to_owned();
        let joined = fx
            .mutate(
                "roomManage",
                json!({
                    "sessionId": room_id,
                    "action": {
                        "kind": "add_members",
                        "memberSessionIds": [baka_a, baka_fork, ordinary]
                    }
                }),
            )
            .await;
        assert_eq!(
            joined["added"].as_array().map(Vec::len),
            Some(3),
            "{joined}"
        );

        let mut prev_runs = Vec::new();
        for session_id in [&baka_a, &baka_fork, &ordinary] {
            let prev = fx
                .owner
                .latest_session_run(session_id)
                .await
                .expect("previous run")
                .map(|view| view.run);
            prev_runs.push((session_id, prev));
        }

        let _ = fx
            .mutate(
                "send",
                json!({
                    "sessionId": room_id,
                    "message": "check room memory isolation",
                    "mentions": [baka_a, baka_fork, ordinary]
                }),
            )
            .await;
        for (session_id, prev_run) in prev_runs {
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                loop {
                    if let Some(view) = fx
                        .owner
                        .latest_session_run(session_id)
                        .await
                        .expect("latest run")
                        && Some(view.run) != prev_run
                        && view.terminal.is_some()
                    {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for room run on {session_id}"));
            fx.wait_idle(session_id).await;
        }

        let former_run = fx
            .owner
            .latest_session_run(&baka_a)
            .await
            .expect("former run")
            .expect("former run view");
        let fork_run = fx
            .owner
            .latest_session_run(&baka_fork)
            .await
            .expect("fork run")
            .expect("fork run view");
        let ordinary_run = fx
            .owner
            .latest_session_run(&ordinary)
            .await
            .expect("ordinary run")
            .expect("ordinary run view");

        assert_eq!(
            former_run.spec.memory_admission,
            MemoryAdmission::Excluded,
            "restored former Baka must remain MemoryAdmission::Excluded on Room wake"
        );
        assert_eq!(
            fork_run.spec.memory_admission,
            MemoryAdmission::Excluded,
            "Baka-history fork must remain MemoryAdmission::Excluded on Room wake"
        );
        assert_ne!(
            ordinary_run.spec.memory_admission,
            MemoryAdmission::Excluded,
            "pure ordinary session must not be forced into MemoryAdmission::Excluded on Room wake"
        );
    }

    #[tokio::test]
    async fn continue_run_from_room_isolated_run_preserves_memory_exclusion() {
        let captured = Arc::new(Mutex::new(Vec::<Value>::new()));
        let captured_clone = Arc::clone(&captured);

        let mock = mock_ai(Arc::new(Script::default()), move |_, req, n| {
            let captured = Arc::clone(&captured_clone);
            async move {
                captured.lock().await.push(req.raw_body.clone());
                Some(
                    TurnPlan::new()
                        .with_response_id(format!("cont-room-{n}"))
                        .push_text("Room reply")
                        .with_usage(Usage::new(20, 8))
                        .finish(FinishReason::Stop),
                )
            }
        })
        .await;

        let fx = Boundary::open(mock, true).await;
        enable_memory(&fx).await;
        fx.mutate(
            "changeMemory",
            json!({
                "kind": "create",
                "content": "PRIVATE_SHOULD_STAY_EXCLUDED_AFTER_CONTINUE",
                "pinned": true
            }),
        )
        .await;

        let baka = open_baka(&fx).await;
        // Prime Baka with one private turn first.
        let _ = send_and_wait(
            &fx,
            &baka,
            json!({ "message": "warm up", "backend": fx.backend() }),
        )
        .await;
        captured.lock().await.clear();

        // Create Room and wake Baka in the Room so the source Run is MemoryAdmission::Excluded.
        let room = fx
            .mutate(
                "create",
                json!({
                    "title": "Continue Isolation Room",
                    "kind": "room",
                    "automaticTitle": false,
                    "labels": [],
                    "workspace": { "kind": "directory", "path": fx.ws_path }
                }),
            )
            .await;
        let room_id = room["session"]["id"].as_str().unwrap().to_owned();
        fx.mutate(
            "roomManage",
            json!({
                "sessionId": room_id,
                "action": { "kind": "add_members", "memberSessionIds": [baka] }
            }),
        )
        .await;
        let _ = fx
            .mutate(
                "send",
                json!({
                    "sessionId": room_id,
                    "message": "Wake Baka in room",
                    "mentions": [baka]
                }),
            )
            .await;
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if !captured.lock().await.is_empty() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("room wake run");
        fx.wait_idle(&baka).await;

        let room_run_id = fx.query("observe", json!({ "sessionId": baka })).await["latestRunId"]
            .as_str()
            .expect("room run id")
            .to_owned();
        let execution = fx
            .query(
                "execution",
                json!({ "sessionId": baka, "runId": room_run_id }),
            )
            .await;
        captured.lock().await.clear();

        // Call continueRun from that Room-isolated Run.
        let continued = fx
            .mutate(
                "continueRun",
                json!({
                    "sessionId": baka,
                    "sourceRunId": room_run_id,
                    "sourceHighWater": execution["execution"]["highWater"],
                    "model": fx.backend(),
                    "thinkingLevel": null
                }),
            )
            .await;
        assert_eq!(continued["kind"], "started", "{continued}");
        let cont_run_id = continued["execution"]["runId"]
            .as_str()
            .expect("continued runId")
            .to_owned();
        fx.wait_idle(&baka).await;

        let loaded = fx
            .query(
                "loadedMemories",
                json!({ "sessionId": baka, "runId": cont_run_id }),
            )
            .await;
        assert_eq!(
            loaded,
            json!([]),
            "continueRun from Room-isolated Run must keep zero loaded memories: {loaded}"
        );
        let reqs = captured.lock().await;
        let cont_req = reqs.last().expect("continued request");
        assert!(
            first_memory_block(cont_req).is_none(),
            "continueRun from Room-isolated Run must not inject active memory block"
        );
        assert!(
            !cont_req["tools"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|t| t["function"]["name"] == "ManageMemory"),
            "continueRun from Room-isolated Run must not expose ManageMemory tool"
        );
    }

    #[tokio::test]
    async fn manage_memory_pinned_cap_error_redacts_existing_entries_when_agent_read_disabled() {
        let tool_errors = Arc::new(Mutex::new(Vec::<String>::new()));
        let tool_errors_clone = Arc::clone(&tool_errors);

        let mock = mock_ai(Arc::new(Script::default()), move |_, req, n| {
            let tool_errors = Arc::clone(&tool_errors_clone);
            async move {
                for msg in req.raw_body["messages"].as_array().into_iter().flatten() {
                    if msg["role"] == "tool"
                        && let Some(content) = msg["content"].as_str()
                    {
                        tool_errors.lock().await.push(content.to_owned());
                    }
                }
                if tools_after_last_user(&req) == 0 {
                    tool_call(
                        format!("mm-cap-{n}"),
                        "ManageMemory",
                        json!({
                            "action": "add",
                            "content": "21st pinned should fail without leaking",
                            "pinned": true
                        }),
                    )
                } else {
                    Some(
                        TurnPlan::new()
                            .with_response_id("mm-cap-2")
                            .push_text("Handled cap error")
                            .with_usage(Usage::new(25, 8))
                            .finish(FinishReason::Stop),
                    )
                }
            }
        })
        .await;

        let fx = Boundary::open(mock, true).await;
        // Enable memory writes, DISABLE agent reading!
        let rev = fx.policy().await.revision;
        assert!(matches!(
            fx.config
                .set_memory(
                    rev,
                    MemoryPolicy {
                        enabled: true,
                        agent_read_enabled: false,
                    },
                )
                .await
                .expect("set memory"),
            RuntimePolicyMutationResult::Committed { .. }
        ));

        for i in 0..MAX_PINNED_MEMORIES {
            fx.mutate(
                "changeMemory",
                json!({
                    "kind": "create",
                    "content": format!("PRIVATE_PINNED_SECRET_{i}"),
                    "pinned": true
                }),
            )
            .await;
        }

        let baka = open_baka(&fx).await;
        let _ = send_and_wait(
            &fx,
            &baka,
            json!({ "message": "try pinning 21st", "backend": fx.backend() }),
        )
        .await;

        let errs = tool_errors.lock().await;
        assert!(
            errs.iter()
                .any(|e| e.contains("pinned memory limit reached")),
            "expected pinned cap error in tool output: {errs:?}"
        );
        for err in errs.iter() {
            assert!(
                !err.contains("PRIVATE_PINNED_SECRET_") && !err.contains("Current pinned:"),
                "agentReadEnabled=false must not leak existing pinned memory text: {err}"
            );
        }
    }

    #[tokio::test]
    async fn room_isolated_replay_strips_prior_private_manage_memory_calls_and_results() {
        let captured = Arc::new(Mutex::new(Vec::<Value>::new()));
        let captured_clone = Arc::clone(&captured);

        let mock = mock_ai(Arc::new(Script::default()), move |_, req, n| {
            let captured = Arc::clone(&captured_clone);
            async move {
                captured.lock().await.push(req.raw_body.clone());
                let last = last_user(&req);
                if last.contains("list-my-memories") && tools_after_last_user(&req) == 0 {
                    return tool_call(
                        format!("mm-list-{n}"),
                        "ManageMemory",
                        json!({ "action": "list" }),
                    );
                }
                Some(
                    TurnPlan::new()
                        .with_response_id(format!("room-hist-{n}"))
                        .push_text("Done")
                        .with_usage(Usage::new(20, 8))
                        .finish(FinishReason::Stop),
                )
            }
        })
        .await;

        let fx = Boundary::open(mock, true).await;
        fx.mutate(
            "changeMemory",
            json!({
                "kind": "create",
                "content": "PRIVATE_LIST_RESULT_SECRET_TOKEN",
                "pinned": false
            }),
        )
        .await;

        let baka = open_baka(&fx).await;
        // Private Baka turn invokes ManageMemory(list), putting the secret into historical tool results.
        let _ = send_and_wait(
            &fx,
            &baka,
            json!({ "message": "list-my-memories", "backend": fx.backend() }),
        )
        .await;
        assert!(
            captured
                .lock()
                .await
                .iter()
                .any(|b| b.to_string().contains("PRIVATE_LIST_RESULT_SECRET_TOKEN")),
            "private Baka turn should observe ManageMemory(list) result"
        );
        captured.lock().await.clear();

        // Now wake Baka from a Room (MemoryAdmission::Excluded): historical ManageMemory
        // calls and results from the private turn must NOT be replayed into the Room Run.
        let room = fx
            .mutate(
                "create",
                json!({
                    "title": "History Scrub Room",
                    "kind": "room",
                    "automaticTitle": false,
                    "labels": [],
                    "workspace": { "kind": "directory", "path": fx.ws_path }
                }),
            )
            .await;
        let room_id = room["session"]["id"].as_str().unwrap().to_owned();
        fx.mutate(
            "roomManage",
            json!({
                "sessionId": room_id,
                "action": { "kind": "add_members", "memberSessionIds": [baka] }
            }),
        )
        .await;
        let _ = fx
            .mutate(
                "send",
                json!({
                    "sessionId": room_id,
                    "message": "Hello Baka in room after private list",
                    "mentions": [baka]
                }),
            )
            .await;
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if !captured.lock().await.is_empty() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("room wake did not trigger Baka run");
        fx.wait_idle(&baka).await;

        let reqs = captured.lock().await;
        for req in reqs.iter() {
            let serialized = req.to_string();
            assert!(
                !serialized.contains("PRIVATE_LIST_RESULT_SECRET_TOKEN"),
                "Excluded Room Run must not replay prior private ManageMemory results: {serialized}"
            );
        }

        // Also verify external canonical history tail omits ManageMemory when exclude_memory_tools=true.
        let history = fx
            .owner
            .durable
            .session_history(fx.owner.run_owner(), baka.clone());
        let cut = history.capture().await.expect("capture cut");
        let stop = tokio_util::sync::CancellationToken::new();
        let excluded_tail = crate::service::history::readable_context_tail(
            &history,
            &cut,
            None,
            true,
            64 * 1024,
            &stop,
        )
        .await
        .expect("excluded tail");
        assert!(
            !excluded_tail
                .text
                .contains("PRIVATE_LIST_RESULT_SECRET_TOKEN"),
            "Excluded external canonical history must omit ManageMemory results: {}",
            excluded_tail.text
        );
    }

    #[tokio::test]
    async fn external_refresh_flag_survives_send_preflight_peek_until_queue_consume() {
        let mock = mock_ai(Arc::new(Script::default()), move |_, _req, n| async move {
            Some(
                TurnPlan::new()
                    .with_response_id(format!("ext-ref-{n}"))
                    .push_text("OK")
                    .with_usage(Usage::new(20, 8))
                    .finish(FinishReason::Stop),
            )
        })
        .await;

        // Open WITHOUT any local external CLI runtime enabled (local_external == None)
        // to prove remote-only external executors still persist & consume refresh flags.
        let fx = Boundary::open(mock, true).await;
        assert!(
            fx.owner.local_external_owner().is_none(),
            "test fixture must run with local_external == None"
        );
        let baka = open_baka(&fx).await;

        // Prime Baka with 1 memory and 1 completed Run so a warm snapshot exists.
        fx.mutate(
            "changeMemory",
            json!({
                "kind": "create",
                "content": "Warm memory A",
                "pinned": false
            }),
        )
        .await;
        let _ = send_and_wait(
            &fx,
            &baka,
            json!({ "message": "warm turn", "backend": fx.backend() }),
        )
        .await;

        // Add a second memory WITHOUT bumping force_refresh_epoch (simulating ManageMemory(add)).
        let writer = fx.owner.store.data_writer().unwrap();
        writer
            .write(CreateMemory {
                content: "Post-cliff fresh memory B".into(),
                pinned: false,
                source: MemorySource::Baka,
                source_session_id: Some(baka.clone()),
                source_message_id: None,
                expires_at: None,
                now_ms: now(),
                bump_force_refresh: false,
                include_pinned_list_in_error: true,
            })
            .await
            .expect("create memory B");

        // Trigger remote context-usage cliff drop on the work host with local_external == None.
        let refresh =
            fx.owner.executors.memory_refresh().expect(
                "work-host ExternalMemoryRefresh must exist even when local_external is None",
            );
        assert!(
            !refresh
                .observe_remote_context_usage(&baka, 24_000, 24_000)
                .await,
            "initial high usage is not a cliff drop"
        );
        assert!(
            !refresh.peek(&baka).await,
            "normal usage must not set refresh flag"
        );
        assert!(
            refresh
                .observe_remote_context_usage(&baka, 8_000, 8_000)
                .await,
            "24k -> 8k drop must trigger work-host remote compaction refresh"
        );

        // Stage 1: send.rs preflight peeks (consume_external_refresh = false) -> sees fresh memory B
        // AND must NOT clear the flag!
        let preflight = fx
            .owner
            .capture_baka_memory_projection(&baka, false, false)
            .await
            .expect("preflight capture")
            .expect("projection");
        assert!(
            preflight
                .entries
                .iter()
                .any(|e| e.content == "Post-cliff fresh memory B"),
            "preflight peek must see refreshed snapshot"
        );
        assert!(
            refresh.peek(&baka).await,
            "preflight peek must leave refresh flag set for queue admission"
        );

        // Stage 2: queue.rs admission consumes (consume_external_refresh = true) -> sees fresh memory B
        // AND clears the flag so subsequent warm turns reuse normally.
        let admitted = fx
            .owner
            .capture_baka_memory_projection(&baka, false, true)
            .await
            .expect("queue capture")
            .expect("projection");
        assert!(
            admitted
                .entries
                .iter()
                .any(|e| e.content == "Post-cliff fresh memory B"),
            "queue admission must capture refreshed snapshot after preflight peek"
        );
        assert!(
            !refresh.peek(&baka).await,
            "queue admission must consume refresh flag"
        );
    }

    #[tokio::test]
    async fn baka_recall_is_direct_only_while_ordinary_session_recall_stays_nestable() {
        let mock = mock_ai(Arc::new(Script::default()), move |_, _req, n| async move {
            Some(
                TurnPlan::new()
                    .with_response_id(format!("recall-nest-{n}"))
                    .push_text("OK")
                    .with_usage(Usage::new(20, 8))
                    .finish(FinishReason::Stop),
            )
        })
        .await;

        let fx =
            Boundary::open_full(mock, true, "danger_full_access", None, None, false, true).await;
        let baka = open_baka(&fx).await;
        let ordinary = fx
            .create_session_with_tools("Ordinary Recall Session", &["Recall"])
            .await;

        let baka_selected = fx
            .owner
            .select_catalog_tools(&fx.owner.tools, Some(&baka), None, None);
        assert!(
            baka_selected.as_catalog().is_direct_only("Recall"),
            "Baka Recall must be DirectOnly so Code Mode exec cannot nest tools.Recall"
        );
        assert!(
            !baka_selected.as_catalog().nested().contains("Recall"),
            "Baka Recall must not appear in Code Mode nested catalog"
        );
        assert!(
            baka_selected.as_catalog().direct_only().contains("Recall"),
            "Baka Recall must remain directly callable at top level"
        );

        let ordinary_selected =
            fx.owner
                .select_catalog_tools(&fx.owner.tools, Some(&ordinary), None, None);
        assert!(
            !ordinary_selected.as_catalog().is_direct_only("Recall"),
            "Ordinary session Recall must stay Nestable"
        );
        assert!(
            ordinary_selected.as_catalog().nested().contains("Recall"),
            "Ordinary session Recall must remain available in nested catalog"
        );
    }

    #[test]
    fn compacted_context_memory_projection_round_trips_and_remains_backwards_compatible() {
        use maka_agent_facts::context::{
            CheckpointContent, CheckpointMode, CompactedContext, ContextCheckpoint,
        };
        use maka_agent_facts::durable::{ContentRef, StepId};
        use maka_agent_facts::memory::ActiveMemory;

        let dummy_ref = ContentRef {
            digest: "0".repeat(64),
            bytes: 1,
        };
        let proj = MemoryProjection {
            entries: vec![ActiveMemory {
                id: "m_11112222333344445555666677778888".into(),
                content: "Refreshed post-compaction fact".into(),
                pinned: true,
                created_at: 1_766_700_000_000,
                expires_at: None,
                created_date: Some("2026-12-26".into()),
                expires_date: None,
            }],
            data_version: 2,
            force_refresh_epoch: 1,
            memory_policy_epoch: 0,
            captured_at: 1_766_700_000_000,
            last_used_at: 1_766_700_000_000,
            earliest_expiry: None,
        };
        let ctx = CompactedContext {
            source_capture: dummy_ref.clone(),
            checkpoint: ContextCheckpoint {
                mode: CheckpointMode::PreTurn,
                covered_through: 5,
                source_digest: dummy_ref.digest.clone(),
                previous_checkpoint_id: None,
                summary: CheckpointContent::Text("Summary".into()),
                summary_step_id: StepId::new(),
            },
            native: None,
            summary_origin: None,
            memory_projection: Some(proj.clone()),
            work_facts_delta: None,
        };
        let bytes = serde_json::to_vec(&ctx).unwrap();
        let decoded: CompactedContext = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded.memory_projection.as_ref(), Some(&proj));
        assert_eq!(decoded.memory_projection.unwrap().loaded().len(), 1);
    }

    #[tokio::test]
    async fn pure_read_queries_and_read_only_tool_actions_create_zero_durable_operations() {
        use maka_plugin_core::contract::{Interface, MethodMode};

        let agent_contract = maka_agent_api::contract::contract();
        let Interface::Service { methods } = &agent_contract.interface else {
            panic!("expected agent service contract");
        };
        assert_eq!(methods["roomCore"].mode, MethodMode::Query);
        assert_eq!(methods["manageMemoryList"].mode, MethodMode::Query);
        assert_eq!(methods["selectWorkspace"].mode, MethodMode::Query);

        let proc_contract = maka_workspace_api::processes::contract();
        let Interface::Service {
            methods: proc_methods,
        } = &proc_contract.interface
        else {
            panic!("expected processes service contract");
        };
        assert_eq!(proc_methods["healthStatus"].mode, MethodMode::Query);
        assert_eq!(proc_methods["health"].mode, MethodMode::Mutation);

        let room_id_slot = Arc::new(Mutex::new(String::new()));
        let room_id_for_mock = Arc::clone(&room_id_slot);
        let bg_ref_slot = Arc::new(Mutex::new(String::new()));
        let bg_ref_for_mock = Arc::clone(&bg_ref_slot);
        let captured = Arc::new(Mutex::new(Vec::<Value>::new()));
        let captured_clone = Arc::clone(&captured);

        let mock = mock_ai(Arc::new(Script::default()), move |_, req, n| {
            let room_id_for_mock = Arc::clone(&room_id_for_mock);
            let bg_ref_for_mock = Arc::clone(&bg_ref_for_mock);
            let captured = Arc::clone(&captured_clone);
            async move {
                captured.lock().await.push(req.raw_body.clone());
                let last = last_user(&req);
                let tools_done = tools_after_last_user(&req);
                if last.contains("probe-baka-memory-list") && tools_done == 0 {
                    return tool_call(
                        format!("mm-list-{n}"),
                        "ManageMemory",
                        json!({ "action": "list" }),
                    );
                }
                if last.contains("probe-read-only-tools") {
                    if tools_done == 0 {
                        return tool_call(
                            format!("ar-list-{n}"),
                            "AgentRole",
                            json!({ "action": "list" }),
                        );
                    }
                    if tools_done == 1 {
                        return tool_call(
                            format!("ar-read-{n}"),
                            "AgentRole",
                            json!({ "action": "read", "slug": "nonexistent-role" }),
                        );
                    }
                    if tools_done == 2 {
                        let room_id = room_id_for_mock.lock().await.clone();
                        return tool_call(
                            format!("sm-core-{n}"),
                            "SessionManage",
                            json!({
                                "sessionId": room_id,
                                "action": { "kind": "room_read_core" }
                            }),
                        );
                    }
                    if tools_done == 3 {
                        return tool_call(
                            format!("sm-blank-{n}"),
                            "SessionManage",
                            json!({
                                "sessionId": "   ",
                                "action": { "kind": "room_read_core" }
                            }),
                        );
                    }
                    if tools_done == 4 {
                        return tool_call(
                            format!("sh-bg-{n}"),
                            "Shell",
                            json!({
                                "command": "printf 'bg_health_log_ok\n' && sleep 10",
                                "login": false,
                                "run_in_background": true
                            }),
                        );
                    }
                    if tools_done == 5 {
                        let last_msg = req.messages.last().unwrap();
                        let parsed: Value =
                            serde_json::from_str(&last_msg.text).unwrap_or_else(|_| json!({}));
                        let proc_ref = parsed["value"]["ref"]
                            .as_str()
                            .or_else(|| parsed["ref"].as_str())
                            .unwrap_or_else(|| {
                                panic!(
                                    "expected background Shell ref in tool result: {}",
                                    last_msg.text
                                )
                            })
                            .to_owned();
                        *bg_ref_for_mock.lock().await = proc_ref.clone();
                        return tool_call(
                            format!("bg-health-{n}"),
                            "BackgroundTaskHealth",
                            json!({
                                "ref": proc_ref,
                                "include_logs": true
                            }),
                        );
                    }
                    if tools_done == 6 {
                        let proc_ref = bg_ref_for_mock.lock().await.clone();
                        return tool_call(
                            format!("bg-stop-{n}"),
                            "ProcessStop",
                            json!({ "ref": proc_ref }),
                        );
                    }
                }
                Some(
                    TurnPlan::new()
                        .with_response_id(format!("ro-reply-{n}"))
                        .push_text("OK")
                        .with_usage(Usage::new(30, 8))
                        .finish(FinishReason::Stop),
                )
            }
        })
        .await;

        let fx =
            Boundary::open_full(mock, true, "danger_full_access", None, None, true, false).await;

        struct CountOps;
        impl maka_event_log::connection::Query for CountOps {
            type Output = (i64, Vec<String>);
            fn execute(
                self,
                c: &rusqlite::Connection,
            ) -> Result<Self::Output, maka_event_log::StoreError> {
                let total: i64 =
                    c.query_row("SELECT COUNT(*) FROM application_operations", [], |r| {
                        r.get(0)
                    })?;
                let mut stmt = c.prepare(
                    "SELECT json_extract(maka_content_text(request_json, request_encoding), '$.method')
                     FROM application_operations",
                )?;
                let methods = stmt
                    .query_map([], |r| r.get::<_, Option<String>>(0))?
                    .collect::<Result<Vec<_>, _>>()?
                    .into_iter()
                    .flatten()
                    .collect();
                Ok((total, methods))
            }
        }
        let writer = fx.owner.store.data_writer().unwrap();

        let (ops_before_ws, _) = writer.query(CountOps).await.unwrap();
        let selected = fx
            .query("selectWorkspace", json!({ "path": fx.ws_path }))
            .await;
        assert_eq!(
            selected["path"].as_str().unwrap(),
            std::fs::canonicalize(&fx.ws_path)
                .unwrap()
                .to_str()
                .unwrap()
        );
        let (ops_after_ws, _) = writer.query(CountOps).await.unwrap();
        assert_eq!(
            ops_after_ws, ops_before_ws,
            "selectWorkspace Query must not create durable operations"
        );

        let created_room = fx
            .mutate(
                "create",
                json!({
                    "kind": "room",
                    "title": "Read Core Test Room",
                    "automaticTitle": false,
                    "labels": [],
                    "workspace": { "kind": "directory", "path": fx.ws_path }
                }),
            )
            .await;
        let room_id = created_room["session"]["id"].as_str().unwrap().to_owned();
        *room_id_slot.lock().await = room_id.clone();

        let (ops_before_room_reads, _) = writer.query(CountOps).await.unwrap();
        let room_state = fx.query("roomState", json!({ "sessionId": room_id })).await;
        assert_eq!(room_state["layout"]["primary"], "chat", "{room_state}");
        let room_core = fx.query("roomCore", json!({ "sessionId": room_id })).await;
        assert_eq!(room_core["layout"]["primary"], "chat", "{room_core}");
        let (ops_after_room_reads, _) = writer.query(CountOps).await.unwrap();
        assert_eq!(
            ops_after_room_reads, ops_before_room_reads,
            "roomState and roomCore Queries must not create durable operations"
        );

        let baka_id = open_baka(&fx).await;
        send_and_wait(
            &fx,
            &baka_id,
            json!({ "message": "probe-baka-memory-list", "backend": fx.backend() }),
        )
        .await;
        let baka_req = serde_json::to_string(captured.lock().await.last().unwrap()).unwrap();
        assert!(
            baka_req.contains("counts"),
            "ManageMemory(list) must return memory counts via query: {baka_req}"
        );

        let worker_id = fx
            .create_session_with_tools(
                "Read-only tool probe",
                &[
                    "AgentRole",
                    "SessionManage",
                    "Shell",
                    "BackgroundTaskHealth",
                    "ProcessStop",
                ],
            )
            .await;
        send_and_wait(
            &fx,
            &worker_id,
            json!({ "message": "probe-read-only-tools", "backend": fx.backend() }),
        )
        .await;

        let reqs = captured.lock().await;
        let final_req = serde_json::to_string(reqs.last().unwrap()).unwrap();
        assert!(
            final_req.contains("layout")
                && final_req.contains("writableLocations")
                && final_req.contains("sessionId is required except for join_room")
                && final_req.contains("not_checked")
                && final_req.contains("tracked"),
            "read-only tools must return expected payloads including URL-less BackgroundTaskHealth: {final_req}"
        );
        assert!(
            !final_req.contains("Process service requires its original native call capability"),
            "URL-less BackgroundTaskHealth must keep its bound native capability: {final_req}"
        );
        drop(reqs);

        let (_, op_methods) = writer.query(CountOps).await.unwrap();
        for forbidden in [
            "manageMemory",
            "sessionManage",
            "roomManage",
            "agentRole",
            "health",
        ] {
            assert!(
                !op_methods.iter().any(|m| m == forbidden),
                "read-only tool call must not create durable operation for {forbidden}, saw: {op_methods:?}"
            );
        }

        fx.shutdown().await;
    }
}
