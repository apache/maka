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
//! Search is a derived view over exact Agent history, never an execution source.
use crate::{
    session_catalog::{Record, SessionCatalog},
    session_history::HistoryCut,
    store::invalid,
};
use maka_agent_facts::{attachment::AttachmentRef, durable::*, history::RowPosition};
use maka_event_log::{
    StoreError,
    connection::Query,
    root_store::DataWriter,
    writeback::{Notification, Prepared, Statement},
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use tokio_util::sync::CancellationToken;
use unicode_normalization::{IsNormalized, UnicodeNormalization, is_nfc_quick};
pub(crate) mod document;
mod find;
pub(crate) use find::{
    FindWork, find_index, landmark_ranks, landmarks_count_index, landmarks_selected_index,
};
pub(crate) mod backfill;
pub use backfill::backfill_step;
pub(crate) mod blocks;
pub(crate) mod index;
pub(crate) mod migrate_v58;
pub(crate) mod migrate_v89;
pub(crate) mod query;
mod scan;
pub(crate) use query::{checked_source_cut, checked_source_range};
mod stages;
pub(crate) mod terms;
pub use find::{Find, FindPage, Found, Landmark};
pub(crate) use index::migrate_external_effect_observations;

pub(crate) fn number(n: u64) -> Result<i64, StoreError> {
    i64::try_from(n).map_err(|_| invalid("Recall value exceeds SQLite range"))
}
pub(crate) fn unsigned(n: i64) -> Result<u64, StoreError> {
    u64::try_from(n).map_err(|_| invalid("negative Recall source value"))
}
fn check(stop: &CancellationToken) -> Result<(), StoreError> {
    if stop.is_cancelled() {
        Err(invalid("Recall cancelled"))
    } else {
        Ok(())
    }
}
pub(crate) const HISTORY_PREFIX_DIGEST_SQL: &str = "CASE WHEN typeof(h.prefix_digest)='blob' THEN 'sha256:' || lower(hex(h.prefix_digest)) ELSE h.prefix_digest END";
fn fold(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    if is_nfc_quick(s.chars()) == IsNormalized::Yes {
        return s.to_lowercase();
    }
    s.nfc().collect::<String>().to_lowercase()
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
    ToolCall,
    ToolResult,
    Compaction,
    Failure,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Body,
    Thinking,
    ToolName,
    FailureMessage,
    ErrorClass,
    Arguments,
    Result,
    Receipt,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FieldSpan {
    pub field: Field,
    pub start: usize,
    pub end: usize,
    pub internal: bool,
}
impl FieldSpan {
    pub(crate) fn is_public(&self) -> bool {
        !self.internal && self.field != Field::Receipt
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub fact: maka_agent_facts::durable::FactId,
    pub message_id: String,
    pub position: RowPosition,
    pub run: RunId,
    pub turn_id: String,
    pub timestamp: u64,
    pub role: Role,
    pub body: String,
    pub attachments: Vec<AttachmentRef>,
    pub references: Vec<ContentRef>,
    pub fields: Vec<FieldSpan>,
    pub origin: Option<maka_agent_facts::message::MessageOrigin>,
}
#[derive(Clone)]
pub struct ExcludedTail {
    pub session_id: String,
    pub turn_id: String,
    pub covered_through: u64,
}
pub(crate) fn landmark_label(body: &str) -> String {
    body[..body.floor_char_boundary(body.len().min(96))]
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

#[derive(Clone)]
pub struct SearchQuery {
    pub terms: Vec<String>,
    pub session_id: Option<String>,
    pub since: Option<u64>,
    pub until: Option<u64>,
    pub exclude: Option<ExcludedTail>,
    pub limit: Option<usize>,
    /// Restrict hits to transcript-visible rows and resolve their display anchors.
    pub transcript_only: bool,
    pub tool_before: Option<u64>,
}
impl SearchQuery {
    fn small_window(&self) -> bool {
        self.since
            .zip(self.until)
            .is_some_and(|(a, b)| b - a <= 3_600_000)
    }

    fn normalize(&mut self) -> Result<(), StoreError> {
        if self.terms.is_empty()
            || self.limit == Some(0)
            || self.since.zip(self.until).is_some_and(|(a, b)| a > b)
        {
            return Err(invalid("invalid Recall query"));
        }
        let mut seen = BTreeSet::new();
        let mut terms = vec![];
        for term in &self.terms {
            if term.trim().is_empty() || term.contains('\0') {
                return Err(invalid("empty Recall term"));
            }
            let term = fold(term.trim());
            if seen.insert(term.clone()) {
                terms.push(term);
            }
        }
        self.terms = terms;
        self.since.map(number).transpose()?;
        self.until.map(number).transpose()?;
        Ok(())
    }
}
#[derive(Clone, Debug)]
pub struct Hit {
    pub session: Record,
    pub cut: HistoryCut,
    pub anchor: Message,
    pub messages: Vec<Message>,
    pub matched_terms: Vec<String>,
    pub first_match_folded_byte: usize,
    pub score: f64,
    pub has_more_before: bool,
    pub has_more_after: bool,
}
pub struct Batch {
    pub titles: Vec<Record>,
    pub hits: Vec<Hit>,
    pub next_tool_before: Option<u64>,
    pub gaps: Vec<String>,
}
pub struct Context {
    pub session: Record,
    pub cut: HistoryCut,
    pub anchor: Message,
    pub messages: Vec<Message>,
    pub has_more_before: bool,
    pub has_more_after: bool,
}
#[derive(Clone)]
pub struct RecallStore {
    data: DataWriter,
    owner: RunOwner,
    prefix: String,
}
#[derive(Clone, Copy)]
pub struct ContextWindow {
    pub before: usize,
    pub after: usize,
}

impl RecallStore {
    pub fn new(data: DataWriter, owner: RunOwner, prefix: String) -> Result<Self, StoreError> {
        SessionCatalog::new(data.clone(), owner.clone(), prefix.clone())?;
        Ok(Self {
            data,
            owner,
            prefix,
        })
    }
    pub async fn validate_execution(
        &self,
        execution: ExecutionIdentity,
        stop: &CancellationToken,
    ) -> Result<(), StoreError> {
        crate::session_history::snapshot::run_with_snapshot_rebuild(Some(stop), || {
            self.data
                .query(VerifyExecution(self.clone(), execution.clone()))
        })
        .await
    }
    pub async fn capture(
        &self,
        session: String,
        through: Option<u64>,
    ) -> Result<HistoryCut, StoreError> {
        crate::cold_archive::ensure_thawed(&self.data, &self.owner, &session).await?;
        ensure_session_caught_up_through(&self.data, &self.owner, &session, through, None).await?;
        self.data
            .query(Capture(self.clone(), session, through))
            .await
    }
    pub async fn positions(
        &self,
        cut: HistoryCut,
        anchor: Option<RowPosition>,
        reverse: bool,
        include_internal: bool,
        limit: u32,
        stop: CancellationToken,
    ) -> Result<Vec<RowPosition>, StoreError> {
        crate::cold_archive::ensure_thawed(&self.data, &self.owner, &cut.session).await?;
        ensure_session_caught_up_through(
            &self.data,
            &self.owner,
            &cut.session,
            Some(cut.through_sequence),
            Some(&stop),
        )
        .await?;
        self.data
            .query(find::ReadPositions(
                self.clone(),
                cut,
                anchor,
                reverse,
                include_internal,
                limit,
                stop,
            ))
            .await
    }
    pub async fn find_page(
        &self,
        cut: HistoryCut,
        input: Find,
        stop: CancellationToken,
    ) -> Result<FindPage, StoreError> {
        crate::cold_archive::ensure_thawed(&self.data, &self.owner, &cut.session).await?;
        ensure_session_caught_up_through(
            &self.data,
            &self.owner,
            &cut.session,
            Some(cut.through_sequence),
            Some(&stop),
        )
        .await?;
        self.data
            .query(find::ReadFind(self.clone(), cut, input, stop))
            .await
    }
    pub async fn landmarks(
        &self,
        cut: HistoryCut,
        limit: u32,
        stop: CancellationToken,
    ) -> Result<Vec<Landmark>, StoreError> {
        crate::cold_archive::ensure_thawed(&self.data, &self.owner, &cut.session).await?;
        ensure_session_caught_up_through(
            &self.data,
            &self.owner,
            &cut.session,
            Some(cut.through_sequence),
            Some(&stop),
        )
        .await?;
        self.data
            .query(find::ReadLandmarks(self.clone(), cut, limit, stop))
            .await
    }
    pub async fn search(
        &self,
        mut query: SearchQuery,
        before: usize,
        after: usize,
        stop: CancellationToken,
    ) -> Result<Batch, StoreError> {
        query.normalize()?;
        check(&stop)?;
        let mut repair_rounds = 0u32;
        loop {
            let attempt =
                crate::session_history::snapshot::run_with_snapshot_rebuild(Some(&stop), || {
                    self.data.query(TrySearch(
                        self.clone(),
                        query.clone(),
                        before,
                        after,
                        stop.clone(),
                    ))
                })
                .await?;
            let attempt = match attempt {
                SearchAttempt::NeedsCatchUp(mut snapshot) => {
                    let mut history_repaired = Vec::new();
                    for (session, through) in &snapshot.lagging {
                        crate::cold_archive::ensure_thawed(&self.data, &self.owner, session)
                            .await?;
                        let progress = catch_up_session_batches(
                            &self.data,
                            &self.owner,
                            session,
                            Some(*through),
                            Some(&stop),
                        )
                        .await?;
                        if progress.history_repaired {
                            history_repaired.push(session.clone());
                        }
                    }
                    for session in history_repaired {
                        check(&stop)?;
                        let cut = self
                            .data
                            .query(Capture(self.clone(), session.clone(), None))
                            .await?;
                        catch_up_session_batches(
                            &self.data,
                            &self.owner,
                            &session,
                            Some(cut.through_sequence),
                            Some(&stop),
                        )
                        .await?;
                        snapshot.cuts.insert(session, cut);
                    }
                    crate::session_history::snapshot::run_with_snapshot_rebuild(Some(&stop), || {
                        self.data.query(Search(
                            self.clone(),
                            query.clone(),
                            snapshot.cuts.clone(),
                            before,
                            after,
                            stop.clone(),
                        ))
                    })
                    .await?
                }
                other => other,
            };
            match attempt {
                SearchAttempt::Ready(batch) => return Ok(batch),
                SearchAttempt::NeedsHistoryRepair(sessions) => {
                    repair_rounds += 1;
                    if repair_rounds > 2 {
                        return Err(invalid("Recall history chain remained corrupt"));
                    }
                    let mut repaired = false;
                    for session in sessions {
                        check(&stop)?;
                        repaired |= self
                            .data
                            .write(RepairSessionHistory(self.owner.clone(), session))
                            .await?;
                    }
                    if !repaired && repair_rounds > 1 {
                        return Err(invalid("Recall history chain remained corrupt"));
                    }
                }
                SearchAttempt::NeedsCatchUp(_) => {
                    return Err(invalid(
                        "Recall search cuts remained behind canonical history",
                    ));
                }
            }
        }
    }
    pub async fn context(
        &self,
        session: String,
        anchor: String,
        window: ContextWindow,
        cut: Option<HistoryCut>,
        exclude: Option<ExcludedTail>,
        stop: CancellationToken,
    ) -> Result<Context, StoreError> {
        check(&stop)?;
        self.session(&session)?;
        crate::cold_archive::ensure_thawed(&self.data, &self.owner, &session).await?;
        let through = match &cut {
            Some(cut) => {
                if cut.session != session {
                    return Err(StoreError::EventConflict);
                }
                Some(cut.through_sequence)
            }
            None => None,
        };
        ensure_session_caught_up_through(&self.data, &self.owner, &session, through, Some(&stop))
            .await?;
        let cut = match cut {
            Some(cut) => cut,
            None => {
                self.data
                    .query(Capture(self.clone(), session.clone(), None))
                    .await?
            }
        };
        crate::session_history::snapshot::run_with_snapshot_rebuild(Some(&stop), || {
            self.data.query(ReadContext(
                self.clone(),
                session.clone(),
                anchor.clone(),
                window.before,
                window.after,
                Some(cut.clone()),
                exclude.clone(),
                stop.clone(),
            ))
        })
        .await
    }
    pub async fn rebuild(&self, session: String) -> Result<(), StoreError> {
        self.session(&session)?;
        if crate::cold_archive::thaw_rebuilding_pruned_recall(&self.data, &self.owner, &session)
            .await?
        {
            return Ok(());
        }
        self.data.write(Rebuild(self.clone(), session)).await
    }
    pub async fn exclusion(&self, run: RunId) -> Result<ExcludedTail, StoreError> {
        self.data.query(Exclusion(self.clone(), run)).await
    }
    fn session(&self, id: &str) -> Result<(), StoreError> {
        maka_agent_facts::interaction::entity_id(id).map_err(invalid)?;
        if !id.starts_with(&self.prefix) {
            return Err(StoreError::SessionNotFound);
        }
        Ok(())
    }
    fn key(&self) -> Result<String, StoreError> {
        Ok(serde_json::to_string(&self.owner)?)
    }
    fn catalog(&self) -> Result<SessionCatalog, StoreError> {
        SessionCatalog::new(self.data.clone(), self.owner.clone(), self.prefix.clone())
    }
}
struct VerifyExecution(RecallStore, ExecutionIdentity);
impl Query for VerifyExecution {
    type Output = crate::session_history::snapshot::IndexedRead<()>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        self.0.session(&self.1.session_id)?;
        let view = crate::sql::load(c, self.1.run_id, &[], false)?;
        if view.spec.owner != self.0.owner
            || view.spec.session_id != self.1.session_id
            || view.spec.turn_id != self.1.turn_id
        {
            return Err(invalid("Recall Run belongs to another owner or Session"));
        }
        if view.terminal.is_some() || view.stopped {
            return Err(invalid("Recall Run closed"));
        }
        let record = match crate::session_catalog::records_in_snapshot(
            c,
            &self.0.catalog()?,
            &[self.1.session_id],
        ) {
            Ok(mut records) => records.pop().ok_or(StoreError::SessionNotFound)?,
            Err(crate::session_history::snapshot::IndexedReadError::NeedsRebuild(snapshots)) => {
                return Ok(crate::session_history::snapshot::IndexedRead::NeedsRebuild(
                    snapshots,
                ));
            }
            Err(crate::session_history::snapshot::IndexedReadError::Store(error)) => {
                return Err(error);
            }
        };
        if record.metadata.archived {
            return Err(invalid("Recall Session archived"));
        }
        Ok(crate::session_history::snapshot::IndexedRead::Ready(()))
    }
}
struct Capture(RecallStore, String, Option<u64>);
impl Query for Capture {
    type Output = HistoryCut;
    fn execute(self, c: &Connection) -> Result<HistoryCut, StoreError> {
        self.0.session(&self.1)?;
        crate::session_history::capture_at(c, &self.0.owner, &self.1, self.2)
    }
}
pub(crate) struct SearchSnapshot {
    pub cuts: BTreeMap<String, HistoryCut>,
    pub lagging: Vec<(String, u64)>,
}
pub(crate) enum SearchAttempt {
    Ready(Batch),
    NeedsHistoryRepair(Vec<String>),
    NeedsCatchUp(SearchSnapshot),
}
struct TrySearch(RecallStore, SearchQuery, usize, usize, CancellationToken);
impl Query for TrySearch {
    type Output = crate::session_history::snapshot::IndexedRead<SearchAttempt>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        crate::session_history::snapshot::IndexedRead::from_result(query::try_search_or_capture(
            c, self,
        ))
    }
}
struct Search(
    RecallStore,
    SearchQuery,
    BTreeMap<String, HistoryCut>,
    usize,
    usize,
    CancellationToken,
);
impl Query for Search {
    type Output = crate::session_history::snapshot::IndexedRead<SearchAttempt>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        crate::session_history::snapshot::IndexedRead::from_result(query::search(c, self))
    }
}
struct ReadContext(
    RecallStore,
    String,
    String,
    usize,
    usize,
    Option<HistoryCut>,
    Option<ExcludedTail>,
    CancellationToken,
);
impl Query for ReadContext {
    type Output = crate::session_history::snapshot::IndexedRead<Context>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        crate::session_history::snapshot::IndexedRead::from_result(query::context(c, self))
    }
}
struct Exclusion(RecallStore, RunId);
impl Query for Exclusion {
    type Output = ExcludedTail;
    fn execute(self, c: &Connection) -> Result<ExcludedTail, StoreError> {
        query::exclusion(c, &self.0, self.1)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CatchUpProgress {
    pub history_repaired: bool,
}

struct IsArchived(RunOwner, String);
impl Query for IsArchived {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<bool, StoreError> {
        let owner = serde_json::to_string(&self.0)?;
        crate::cold_archive::is_archived_sync(c, &owner, &self.1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CatchUpAttempt {
    Done { history_repaired: bool },
    More { history_repaired: bool },
    NeedsRebuild(index::CatchUpDivergence),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RebuildOutcome {
    Rebuilt { history_repaired: bool },
    SkippedArchived,
    SkippedHealthy,
    SkippedHistoryIncomplete,
}

struct CatchUpLoopResult {
    history_repaired: bool,
    divergence: Option<index::CatchUpDivergence>,
}

pub(crate) async fn catch_up_session_batches(
    data: &DataWriter,
    owner: &RunOwner,
    session: &str,
    through: Option<u64>,
    stop: Option<&CancellationToken>,
) -> Result<CatchUpProgress, StoreError> {
    if data
        .query(IsArchived(owner.clone(), session.to_owned()))
        .await?
    {
        return Ok(CatchUpProgress::default());
    }
    let mut history_repaired = false;
    let mut rebuilt = false;
    let mut healthy_retried = false;
    let mut history_retried = false;
    loop {
        let status = catch_up_session_loop(data, owner, session, through, stop).await?;
        history_repaired |= status.history_repaired;
        let Some(divergence) = status.divergence else {
            return Ok(CatchUpProgress { history_repaired });
        };
        if rebuilt {
            return Err(invalid(format!(
                "Recall index for session {session} remained divergent after rebuild: {}",
                divergence.kind()
            )));
        }
        if let Some(stop) = stop {
            check(stop)?;
        }
        match data
            .write(RebuildCatchUp(owner.clone(), session.to_owned()))
            .await?
        {
            RebuildOutcome::Rebuilt {
                history_repaired: repaired,
            } => {
                rebuilt = true;
                history_repaired |= repaired;
            }
            RebuildOutcome::SkippedArchived => {
                return Ok(CatchUpProgress { history_repaired });
            }
            RebuildOutcome::SkippedHistoryIncomplete => {
                if history_retried {
                    return Err(invalid(format!(
                        "session history for {session} remained incomplete during Recall rebuild"
                    )));
                }
                history_retried = true;
                let repaired = data
                    .write(RepairSessionHistory(owner.clone(), session.to_owned()))
                    .await?;
                history_repaired |= repaired;
                if repaired {
                    return Ok(CatchUpProgress { history_repaired });
                }
            }
            RebuildOutcome::SkippedHealthy => {
                if healthy_retried {
                    return Err(invalid(format!(
                        "Recall index for session {session} reported divergent state: {}",
                        divergence.kind()
                    )));
                }
                healthy_retried = true;
            }
        }
    }
}

async fn catch_up_session_loop(
    data: &DataWriter,
    owner: &RunOwner,
    session: &str,
    through: Option<u64>,
    stop: Option<&CancellationToken>,
) -> Result<CatchUpLoopResult, StoreError> {
    let mut history_repaired = false;
    loop {
        if let Some(stop) = stop {
            check(stop)?;
        }
        match data
            .write(CatchUpSession(owner.clone(), session.to_owned(), through))
            .await?
        {
            CatchUpAttempt::Done {
                history_repaired: repaired,
            } => {
                return Ok(CatchUpLoopResult {
                    history_repaired: history_repaired || repaired,
                    divergence: None,
                });
            }
            CatchUpAttempt::More {
                history_repaired: repaired,
            } => {
                history_repaired |= repaired;
                tokio::task::yield_now().await;
            }
            CatchUpAttempt::NeedsRebuild(divergence) => {
                return Ok(CatchUpLoopResult {
                    history_repaired,
                    divergence: Some(divergence),
                });
            }
        }
    }
}

pub async fn ensure_session_caught_up_through(
    data: &DataWriter,
    owner: &RunOwner,
    session: &str,
    through: Option<u64>,
    stop: Option<&CancellationToken>,
) -> Result<(), StoreError> {
    if let Some(stop) = stop {
        check(stop)?;
    }
    let repair = data
        .query(NeedsHistoryRepair(owner.clone(), session.to_owned()))
        .await?;
    if repair {
        data.write(RepairSessionHistory(owner.clone(), session.to_owned()))
            .await?;
        return Ok(());
    }
    let needs = data
        .query(NeedsCatchUpSession(
            owner.clone(),
            session.to_owned(),
            through,
        ))
        .await?;
    if !needs {
        return Ok(());
    }
    catch_up_session_batches(data, owner, session, through, stop).await?;
    Ok(())
}

async fn ensure_owner_caught_up_cancellable(
    data: &DataWriter,
    owner: &RunOwner,
    stop: Option<&CancellationToken>,
) -> Result<(), StoreError> {
    if let Some(stop) = stop {
        check(stop)?;
    }
    let needs = data.query(NeedsCatchUpOwner(owner.clone())).await?;
    if !needs {
        return Ok(());
    }
    loop {
        if let Some(stop) = stop {
            check(stop)?;
        }
        let has_more = data.write(CatchUpOwner(owner.clone())).await?;
        if !has_more && !data.query(NeedsCatchUpOwner(owner.clone())).await? {
            break;
        }
        tokio::task::yield_now().await;
    }
    Ok(())
}

#[inline(never)]
pub fn ensure_session_caught_up<'a>(
    data: &'a DataWriter,
    owner: &'a RunOwner,
    session: &'a str,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), StoreError>> + Send + 'a>> {
    Box::pin(ensure_session_caught_up_through(
        data, owner, session, None, None,
    ))
}

#[inline(never)]
pub fn ensure_owner_caught_up<'a>(
    data: &'a DataWriter,
    owner: &'a RunOwner,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), StoreError>> + Send + 'a>> {
    Box::pin(ensure_owner_caught_up_cancellable(data, owner, None))
}

struct NeedsCatchUpSession(RunOwner, String, Option<u64>);
impl Query for NeedsCatchUpSession {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<bool, StoreError> {
        let owner = serde_json::to_string(&self.0)?;
        index::needs_catch_up_session(c, &owner, &self.1, self.2)
    }
}

struct NeedsHistoryRepair(RunOwner, String);
impl Query for NeedsHistoryRepair {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<bool, StoreError> {
        let owner = serde_json::to_string(&self.0)?;
        index::needs_history_repair(c, &owner, &self.1)
    }
}

struct RepairSessionHistory(RunOwner, String);
impl Statement for RepairSessionHistory {
    type Value = bool;
    type Output = bool;
    fn execute(&self, c: &Connection) -> Result<Prepared<bool>, StoreError> {
        let owner = serde_json::to_string(&self.0)?;
        if crate::cold_archive::is_archived_sync(c, &owner, &self.1)? {
            return Ok(Prepared {
                value: false,
                changed: false,
                notification: Notification::NONE,
            });
        }
        let repaired = crate::session_history::history_incomplete(c, &owner, &self.1)?
            || crate::session_history::history_chain_corrupt(c, &owner, &self.1)?;
        if repaired {
            crate::session_history::rebuild_history_owner(c, &owner, &self.1)?;
            index::rebuild_owner_session_repaired(c, &owner, &self.1)?;
            index::reconcile_orphaned_catalog(c, &owner, &self.1)?;
        }
        Ok(Prepared {
            value: repaired,
            changed: repaired,
            notification: if repaired {
                Notification::METADATA.with_sessions([self.1.clone()])
            } else {
                Notification::NONE
            },
        })
    }
    fn committed(repaired: bool) -> bool {
        repaired
    }
    fn isolated_rejection(e: &StoreError) -> bool {
        matches!(
            e,
            StoreError::InvalidTransition(_) | StoreError::EventConflict | StoreError::Json(_)
        )
    }
}

struct NeedsCatchUpOwner(RunOwner);
impl Query for NeedsCatchUpOwner {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<bool, StoreError> {
        let owner = serde_json::to_string(&self.0)?;
        index::needs_catch_up_owner(c, &owner)
    }
}

struct CatchUpSession(RunOwner, String, Option<u64>);
impl Statement for CatchUpSession {
    type Value = CatchUpAttempt;
    type Output = CatchUpAttempt;
    fn execute(&self, c: &Connection) -> Result<Prepared<CatchUpAttempt>, StoreError> {
        let owner = serde_json::to_string(&self.0)?;
        c.execute_batch("SAVEPOINT recall_catch_up_step")?;
        match index::catch_up_session_step(c, &self.0, &owner, &self.1, self.2) {
            Ok(step) => {
                if let Err(error) = c.execute_batch("RELEASE recall_catch_up_step") {
                    let _ = c.execute_batch(
                        "ROLLBACK TO recall_catch_up_step; RELEASE recall_catch_up_step",
                    );
                    return Err(error.into());
                }
                let history_repaired = step.history_repaired;
                Ok(Prepared {
                    value: if step.has_more {
                        CatchUpAttempt::More { history_repaired }
                    } else {
                        CatchUpAttempt::Done { history_repaired }
                    },
                    changed: step.changed,
                    notification: match step.changed_session {
                        Some(session) => Notification::METADATA.with_sessions([session]),
                        None => Notification::NONE,
                    },
                })
            }
            Err(index::CatchUpError::Diverged(divergence)) => {
                if let Err(cleanup) = c
                    .execute_batch("ROLLBACK TO recall_catch_up_step; RELEASE recall_catch_up_step")
                {
                    return Err(StoreError::RollbackFailed {
                        cause: std::sync::Arc::new(StoreError::InvalidTransition(format!(
                            "Recall catch-up diverged: {}",
                            divergence.kind()
                        ))),
                        cleanup,
                    });
                }
                Ok(Prepared {
                    value: CatchUpAttempt::NeedsRebuild(divergence),
                    changed: false,
                    notification: Notification::NONE,
                })
            }
            Err(index::CatchUpError::Store(error)) => {
                if let Err(cleanup) = c
                    .execute_batch("ROLLBACK TO recall_catch_up_step; RELEASE recall_catch_up_step")
                {
                    return Err(StoreError::RollbackFailed {
                        cause: std::sync::Arc::new(error),
                        cleanup,
                    });
                }
                Err(error)
            }
        }
    }
    fn committed(attempt: CatchUpAttempt) -> CatchUpAttempt {
        attempt
    }
    fn isolated_rejection(e: &StoreError) -> bool {
        matches!(
            e,
            StoreError::InvalidTransition(_) | StoreError::EventConflict | StoreError::Json(_)
        )
    }
}

struct CatchUpOwner(RunOwner);
impl Statement for CatchUpOwner {
    type Value = bool;
    type Output = bool;
    fn execute(&self, c: &Connection) -> Result<Prepared<bool>, StoreError> {
        let step = index::catch_up_owner_step(c, &self.0)?;
        let notification = match step.changed_session {
            Some(session) => Notification::METADATA.with_sessions([session]),
            None => Notification::NONE,
        };
        Ok(Prepared {
            value: step.has_more,
            changed: step.changed,
            notification,
        })
    }
    fn committed(has_more: bool) -> bool {
        has_more
    }
    fn isolated_rejection(e: &StoreError) -> bool {
        matches!(
            e,
            StoreError::InvalidTransition(_) | StoreError::EventConflict | StoreError::Json(_)
        )
    }
}

struct Rebuild(RecallStore, String);
impl Statement for Rebuild {
    type Value = ();
    type Output = ();
    fn execute(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
        index::rebuild(c, &self.0, &self.1)?;
        Ok(Prepared {
            value: (),
            changed: true,
            notification: Notification::METADATA.with_sessions([self.1.clone()]),
        })
    }
    fn committed(_: ()) {}
    fn isolated_rejection(e: &StoreError) -> bool {
        matches!(
            e,
            StoreError::InvalidTransition(_) | StoreError::EventConflict | StoreError::Json(_)
        )
    }
}

struct RebuildCatchUp(RunOwner, String);
impl Statement for RebuildCatchUp {
    type Value = RebuildOutcome;
    type Output = RebuildOutcome;
    fn execute(&self, c: &Connection) -> Result<Prepared<RebuildOutcome>, StoreError> {
        let owner = serde_json::to_string(&self.0)?;
        if crate::cold_archive::is_archived_sync(c, &owner, &self.1)? {
            return Ok(Prepared {
                value: RebuildOutcome::SkippedArchived,
                changed: false,
                notification: Notification::NONE,
            });
        }
        match index::session_state(c, &owner, &self.1)? {
            index::SessionState::HistoryIncomplete => {
                return Ok(Prepared {
                    value: RebuildOutcome::SkippedHistoryIncomplete,
                    changed: false,
                    notification: Notification::NONE,
                });
            }
            index::SessionState::Healthy | index::SessionState::Lagging => {
                return Ok(Prepared {
                    value: RebuildOutcome::SkippedHealthy,
                    changed: false,
                    notification: Notification::NONE,
                });
            }
            index::SessionState::HistoryCorrupt => {
                crate::session_history::rebuild_history_owner(c, &owner, &self.1)?;
                index::rebuild_owner_session_repaired(c, &owner, &self.1)?;
                index::reconcile_orphaned_catalog(c, &owner, &self.1)?;
                return Ok(Prepared {
                    value: RebuildOutcome::Rebuilt {
                        history_repaired: true,
                    },
                    changed: true,
                    notification: Notification::METADATA.with_sessions([self.1.clone()]),
                });
            }
            index::SessionState::Diverged => {
                index::rebuild_owner_session_repaired(c, &owner, &self.1)?;
                index::reconcile_orphaned_catalog(c, &owner, &self.1)?;
                return Ok(Prepared {
                    value: RebuildOutcome::Rebuilt {
                        history_repaired: false,
                    },
                    changed: true,
                    notification: Notification::METADATA.with_sessions([self.1.clone()]),
                });
            }
        }
    }
    fn committed(outcome: RebuildOutcome) -> RebuildOutcome {
        outcome
    }
    fn isolated_rejection(e: &StoreError) -> bool {
        matches!(
            e,
            StoreError::InvalidTransition(_) | StoreError::EventConflict | StoreError::Json(_)
        )
    }
}
