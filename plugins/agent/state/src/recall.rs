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
pub(crate) mod index;
pub(crate) mod migrate_v58;
mod query;
pub(crate) use query::checked_source_cut;
pub(crate) mod terms;
pub use find::{Find, FindPage, Found, Landmark};
pub(crate) use index::migrate_external_effect_observations;
#[cfg(test)]
pub(crate) use index::{index_fact, index_fact_v55};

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
}
impl SearchQuery {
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
    pub score: f64,
    pub has_more_before: bool,
    pub has_more_after: bool,
}
pub struct Batch {
    pub titles: Vec<Record>,
    pub hits: Vec<Hit>,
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
        match crate::session_history::snapshot::run_with_snapshot_rebuild(Some(&stop), || {
            self.data.query(TrySearch(
                self.clone(),
                query.clone(),
                before,
                after,
                stop.clone(),
            ))
        })
        .await?
        {
            SearchAttempt::Ready(batch) => Ok(batch),
            SearchAttempt::NeedsCatchUp(snapshot) => {
                for (session, through) in &snapshot.lagging {
                    catch_up_session_batches(
                        &self.data,
                        &self.owner,
                        session,
                        Some(*through),
                        Some(&stop),
                    )
                    .await?;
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
                .await
            }
        }
    }
    #[cfg(test)]
    pub(crate) async fn search_at_cuts(
        &self,
        mut query: SearchQuery,
        cuts: BTreeMap<String, HistoryCut>,
        before: usize,
        after: usize,
        stop: CancellationToken,
    ) -> Result<Batch, StoreError> {
        query.normalize()?;
        crate::session_history::snapshot::run_with_snapshot_rebuild(Some(&stop), || {
            self.data.query(Search(
                self.clone(),
                query.clone(),
                cuts.clone(),
                before,
                after,
                stop.clone(),
            ))
        })
        .await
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
        let cut = match cut {
            Some(cut) => {
                if cut.session != session {
                    return Err(StoreError::EventConflict);
                }
                cut
            }
            None => self.capture(session.clone(), None).await?,
        };
        if cut.through_sequence > 0 {
            ensure_session_caught_up_through(
                &self.data,
                &self.owner,
                &session,
                Some(cut.through_sequence),
                Some(&stop),
            )
            .await?;
        }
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
    type Output = crate::session_history::snapshot::IndexedRead<Batch>;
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
async fn catch_up_session_batches(
    data: &DataWriter,
    owner: &RunOwner,
    session: &str,
    through: Option<u64>,
    stop: Option<&CancellationToken>,
) -> Result<(), StoreError> {
    loop {
        if let Some(stop) = stop {
            check(stop)?;
        }
        let has_more = data
            .write(CatchUpSession(owner.clone(), session.to_owned(), through))
            .await?;
        if !has_more {
            break;
        }
        tokio::task::yield_now().await;
    }
    Ok(())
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
    catch_up_session_batches(data, owner, session, through, stop).await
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
        if !has_more {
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

#[inline(never)]
pub fn ensure_owner_caught_up_if_hidden_spans<'a>(
    data: &'a DataWriter,
    owner: &'a RunOwner,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), StoreError>> + Send + 'a>> {
    Box::pin(async move {
        let needs = data
            .query(NeedsCatchUpOwnerIfHiddenSpans(owner.clone()))
            .await?;
        if !needs {
            return Ok(());
        }
        loop {
            let has_more = data.write(CatchUpOwner(owner.clone())).await?;
            if !has_more {
                break;
            }
            tokio::task::yield_now().await;
        }
        Ok(())
    })
}

struct NeedsCatchUpSession(RunOwner, String, Option<u64>);
impl Query for NeedsCatchUpSession {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<bool, StoreError> {
        let owner = serde_json::to_string(&self.0)?;
        index::needs_catch_up_session(c, &owner, &self.1, self.2)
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

struct NeedsCatchUpOwnerIfHiddenSpans(RunOwner);
impl Query for NeedsCatchUpOwnerIfHiddenSpans {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<bool, StoreError> {
        if !index::has_hidden_spans(c)? {
            return Ok(false);
        }
        let owner = serde_json::to_string(&self.0)?;
        index::needs_catch_up_owner(c, &owner)
    }
}

struct CatchUpSession(RunOwner, String, Option<u64>);
impl Statement for CatchUpSession {
    type Value = (bool, Vec<index::PendingFtsOp>);
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let owner = serde_json::to_string(&self.0)?;
        let (step, pending_fts) =
            index::catch_up_session_step_deferred(c, &self.0, &owner, &self.1, self.2)?;
        Ok(Prepared {
            value: (step.has_more, pending_fts),
            changed: step.changed,
            notification: Notification::NONE,
        })
    }
    fn finalize_batch(value: &mut Self::Value, c: &Connection) -> Result<(), StoreError> {
        index::flush_pending_fts(c, &mut value.1)
    }
    fn committed((has_more, _): Self::Value) -> bool {
        has_more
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
    type Value = (bool, Vec<index::PendingFtsOp>);
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let (step, pending_fts) = index::catch_up_owner_step_deferred(c, &self.0)?;
        Ok(Prepared {
            value: (step.has_more, pending_fts),
            changed: step.changed,
            notification: Notification::NONE,
        })
    }
    fn finalize_batch(value: &mut Self::Value, c: &Connection) -> Result<(), StoreError> {
        index::flush_pending_fts(c, &mut value.1)
    }
    fn committed((has_more, _): Self::Value) -> bool {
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
    fn execute(self, c: &Connection) -> Result<Prepared<()>, StoreError> {
        index::rebuild(c, &self.0, &self.1)?;
        Ok(Prepared {
            value: (),
            changed: true,
            notification: Notification::METADATA.with_sessions([self.1]),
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

#[cfg(test)]
mod tests {
    use super::fold;
    use unicode_normalization::UnicodeNormalization;

    #[test]
    fn fold_matches_nfc_lowercase_across_ascii_unicode_and_cjk() {
        for sample in [
            "",
            "Hello, World! 0123_SQLite",
            "Café CAFÉ",
            "é é É",
            "Σσς ß İ Å",
            "数据库迁移 Incremental_Vacuum 2026🚀",
            "ậ Ậ",
        ] {
            let reference = sample.nfc().collect::<String>().to_lowercase();
            assert_eq!(fold(sample), reference, "mismatch for {sample:?}");
        }
    }
}
