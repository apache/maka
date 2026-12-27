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
//! Immutable historical sources, with actual Root ownership separate from their descriptors.
use super::*;
use crate::{ContentBlob, store::invalid};
use maka_agent_facts::{
    artifact::{Artifact, PublishedArtifact},
    history_snapshot::{
        Entry, InventoryPage, Manifest, Origin, PAGE_ENTRIES, SNAPSHOT_VERSION, SnapshotId,
    },
};
use rusqlite::{OptionalExtension, params};

/// Native admission supplies either a held quiescence guard or the captured
/// reason this checkpoint cannot be used for continuation.
pub enum ContinuationCapture {
    Eligible(crate::SessionQuiescenceGuard),
    Ineligible(maka_agent_facts::history_snapshot::ContinuationRejection),
}

mod archive;
mod wire;
pub use wire::read_archive_manifest;
mod capture;
pub(crate) mod catalog;
mod checkpoint;
pub(in crate::session_history) mod metrics_metadata;
mod model_evidence;
pub(crate) use checkpoint::checkpoint_member;
mod imported;
mod ingest;
mod install;
pub(in crate::session_history) mod navigation;
pub use archive::ExportedSnapshot;
pub use imported::{IMPORT_TAPE_MAGIC, ImportedCaptureRequest, ImportedSessions};
pub(crate) use imported::{ImportedSessionIds, LatestImportedSessionsBySource};
pub(crate) use install::project_discovery;
pub use install::{AdoptSnapshot, Adoption};
pub(crate) use navigation::{IndexedRead, IndexedReadError, run_with_snapshot_rebuild};
mod positions;
mod read;
pub(crate) use read::imported_artifacts;
#[cfg(test)]
pub(crate) fn open_adopted_manifest_for_test(
    c: &rusqlite::Connection,
    owner: &RunOwner,
    session: &str,
    cut: &HistoryCut,
    target: RunId,
) -> Result<(SnapshotId, ContentRef, Manifest), StoreError> {
    let namespace = HistoryNamespace {
        owner: owner.clone(),
        session: session.to_owned(),
    };
    let snap = read::TransactionSnapshot::open(c, &namespace, cut, target)?;
    let manifest = snap.manifest()?;
    let id = snap.id();
    let reference = snap.manifest_ref();
    Ok((id, reference, manifest))
}
mod subset;
pub use subset::{ForkSnapshot, ForkSnapshotSource};

/// Retain the original capture identity across uncertain acknowledgement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CaptureRequest {
    pub id: SnapshotId,
    pub cut: HistoryCut,
}

/// Constructed by an authorized native read/adoption, never deserialized from a
/// resource locator. Every use rechecks the exact original pin/manifest binding.
#[derive(Clone)]
pub struct Snapshot {
    data: DataWriter,
    id: SnapshotId,
    manifest: ContentRef,
    authority_id: SnapshotId,
    authority_manifest: ContentRef,
    access: Access,
}
#[derive(Clone)]
enum Access {
    Imported {
        owner: RunOwner,
        session: String,
        operation: uuid::Uuid,
    },
    Captured {
        owner: RunOwner,
        session: String,
    },
    Adopted {
        owner: RunOwner,
        session: String,
        run: RunId,
    },
}

#[derive(Clone, Debug)]
pub struct SnapshotPage {
    pub items: Vec<HistoryItem>,
    pub next: Option<u64>,
}
#[derive(Clone, Debug)]
pub struct ImportedPage {
    pub items: Vec<(u64, maka_agent_facts::history_snapshot::ImportedMessage)>,
    pub next: Option<u64>,
}
#[derive(Clone, Debug)]
pub struct SnapshotSources {
    pub sources: Vec<Source>,
    pub next: Option<u64>,
}
#[derive(Clone, Debug)]
pub struct Source {
    pub position: u64,
    pub source: ContentRef,
    pub resources: ContentRef,
}

impl SessionHistory {
    fn bind_captured_snapshot(&self, id: SnapshotId, manifest: ContentRef) -> Snapshot {
        Snapshot {
            data: self.data.clone(),
            id,
            authority_id: id,
            authority_manifest: manifest.clone(),
            manifest,
            access: Access::Captured {
                owner: self.namespace.owner.clone(),
                session: self.namespace.session.clone(),
            },
        }
    }
    pub async fn capture_snapshot(
        &self,
        request: CaptureRequest,
        stop: tokio_util::sync::CancellationToken,
    ) -> Result<Snapshot, StoreError> {
        crate::recall::ensure_session_caught_up_through(
            &self.data,
            &self.namespace.owner,
            &self.namespace.session,
            Some(request.cut.through_sequence),
            Some(&stop),
        )
        .await?;
        let manifest = self
            .data
            .write(capture::Capture(
                self.namespace.clone(),
                request.clone(),
                None,
                None,
            ))
            .await?;
        let snapshot = self.bind_captured_snapshot(request.id, manifest);
        Box::pin(snapshot.ensure_navigation(stop)).await?;
        Ok(snapshot)
    }
    pub async fn capture_snapshot_guarded(
        &self,
        request: CaptureRequest,
        guard: maka_event_log::root_store::SessionRevisionGuard,
        stop: tokio_util::sync::CancellationToken,
    ) -> Result<Snapshot, StoreError> {
        self.capture_checkpoint_snapshot(request, guard, None, stop)
            .await
    }
    /// The native owner supplies quiescence only while its Goal and run admission
    /// gates are held and the source has no Goal. Source relationships are checked
    /// again by the capture transaction; ordinary captures remain inspection-only.
    pub async fn capture_checkpoint_snapshot(
        &self,
        request: CaptureRequest,
        guard: maka_event_log::root_store::SessionRevisionGuard,
        continuation: Option<ContinuationCapture>,
        stop: tokio_util::sync::CancellationToken,
    ) -> Result<Snapshot, StoreError> {
        if guard.session_id() != self.namespace.session || !guard.same_root(&self.data) {
            return Err(invalid(
                "source revision guard belongs to another actual Root/session",
            ));
        }
        if let Some(ContinuationCapture::Eligible(q)) = &continuation
            && (q.owner() != &self.namespace.owner
                || q.session() != self.namespace.session
                || !guard.same_root(q.data_writer()))
        {
            return Err(invalid("continuation guard belongs to another source"));
        }
        crate::recall::ensure_session_caught_up_through(
            &self.data,
            &self.namespace.owner,
            &self.namespace.session,
            Some(request.cut.through_sequence),
            Some(&stop),
        )
        .await?;
        let manifest = self
            .data
            .write(capture::Capture(
                self.namespace.clone(),
                request.clone(),
                Some(guard),
                continuation,
            ))
            .await?;
        let snapshot = self.bind_captured_snapshot(request.id, manifest);
        snapshot.ensure_navigation(stop).await?;
        Ok(snapshot)
    }
    pub async fn captured_snapshot(
        &self,
        id: SnapshotId,
        stop: tokio_util::sync::CancellationToken,
    ) -> Result<Option<(CaptureRequest, Snapshot)>, StoreError> {
        let Some((request, manifest)) = self
            .data
            .query(read::Captured(self.namespace.clone(), id))
            .await?
        else {
            return Ok(None);
        };
        let snapshot = self.bind_captured_snapshot(id, manifest);
        snapshot.ensure_navigation(stop).await?;
        Ok(Some((request, snapshot)))
    }
    fn bind_adopted_snapshot(&self, id: SnapshotId, manifest: ContentRef, run: RunId) -> Snapshot {
        Snapshot {
            data: self.data.clone(),
            id,
            authority_id: id,
            authority_manifest: manifest.clone(),
            manifest,
            access: Access::Adopted {
                owner: self.namespace.owner.clone(),
                session: self.namespace.session.clone(),
                run,
            },
        }
    }
    pub(in crate::session_history) fn snapshot_in_snapshot(
        &self,
        c: &Connection,
        cut: &HistoryCut,
        run: RunId,
    ) -> Result<Snapshot, StoreError> {
        let (id, manifest) = read::Open(self.namespace.clone(), cut.clone(), run).execute(c)?;
        Ok(self.bind_adopted_snapshot(id, manifest, run))
    }
    pub(crate) fn catalog_source_in_snapshot(
        &self,
        c: &Connection,
        marker: RunId,
    ) -> Result<Snapshot, StoreError> {
        let cut = super::sql::capture_at(c, &self.namespace.owner, &self.namespace.session, None)?;
        self.snapshot_in_snapshot(c, &cut, marker)
    }
    pub async fn snapshot(&self, cut: &HistoryCut, run: RunId) -> Result<Snapshot, StoreError> {
        let (id, manifest) = self
            .query_explicit_thaw_required(read::Open(self.namespace.clone(), cut.clone(), run))
            .await?;
        Ok(self.bind_adopted_snapshot(id, manifest, run))
    }
}
impl Snapshot {
    pub(super) fn store_instance_id(&self) -> Option<u64> {
        self.data.store_instance_id()
    }
    pub fn id(&self) -> SnapshotId {
        self.id
    }
    pub fn reference(&self) -> &ContentRef {
        &self.manifest
    }
    pub fn same_root(&self, data: &DataWriter) -> bool {
        self.data.same_root(data)
    }
    fn bind_nested_snapshot(&self, id: SnapshotId, manifest: ContentRef) -> Snapshot {
        Snapshot {
            data: self.data.clone(),
            id,
            manifest,
            authority_id: self.authority_id,
            authority_manifest: self.authority_manifest.clone(),
            access: self.access.clone(),
        }
    }
    pub(in crate::session_history) async fn compaction_duration_ms(
        &self,
        run: RunId,
        summary_run: RunId,
        step: StepId,
        sequence: u64,
        stop: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<u64, StoreError> {
        run_with_snapshot_rebuild(stop, || {
            self.data.query(super::source_tree::CompactionDuration(
                super::source_tree::HistoryDataSource::Snapshot(self.clone()),
                run,
                summary_run,
                step,
                sequence,
            ))
        })
        .await
    }
    pub(in crate::session_history) fn manifest_in_snapshot(
        &self,
        c: &Connection,
    ) -> Result<Manifest, StoreError> {
        read::Header(self.clone()).execute(c)
    }
    pub(in crate::session_history) fn run_in_snapshot(
        &self,
        c: &Connection,
        run: RunId,
    ) -> Result<RunSource, StoreError> {
        read::Run(self.clone(), run).execute(c)
    }
    pub(in crate::session_history) fn metadata_in_snapshot<T: serde::de::DeserializeOwned>(
        &self,
        c: &Connection,
        run: RunId,
        reference: &ContentRef,
    ) -> Result<T, StoreError> {
        read::authorize(c, self)?;
        metrics_metadata::original(c, self.id, run, reference)
    }
    pub(in crate::session_history) fn nested_in_snapshot(
        &self,
        c: &Connection,
        run: RunId,
    ) -> Result<Snapshot, StoreError> {
        let (id, manifest) = read::Nested(self.clone(), run).execute(c)?;
        Ok(self.bind_nested_snapshot(id, manifest))
    }
    pub(in crate::session_history) fn latest_source_in_snapshot(
        &self,
        c: &Connection,
    ) -> Result<Option<RunSource>, StoreError> {
        read::LatestSource(self.clone()).execute(c)
    }
    pub(in crate::session_history) async fn source_tree(
        &self,
    ) -> Result<super::source_tree::SourceTree, StoreError> {
        self.data
            .query(super::source_tree::BuildTree(
                super::source_tree::HistoryDataSource::Snapshot(self.clone()),
            ))
            .await
    }
    pub async fn nested(&self, original_marker_run: RunId) -> Result<Snapshot, StoreError> {
        let (id, manifest) = self
            .data
            .query(read::Nested(self.clone(), original_marker_run))
            .await?;
        Ok(self.bind_nested_snapshot(id, manifest))
    }
    pub async fn manifest(&self) -> Result<Manifest, StoreError> {
        self.data.query(read::Header(self.clone())).await
    }
    pub async fn page(&self, after: u64, limit: u32) -> Result<SnapshotPage, StoreError> {
        self.data
            .query(read::Page(self.clone(), after, limit))
            .await
    }
    pub async fn previous_page(
        &self,
        before: Option<u64>,
        limit: u32,
    ) -> Result<SnapshotPage, StoreError> {
        self.data
            .query(read::PreviousPage(self.clone(), before, limit))
            .await
    }
    pub async fn run_revision_through(&self, run: RunId, through: u64) -> Result<u64, StoreError> {
        self.data
            .query(read::RunRevisionThrough(self.clone(), run, through))
            .await
    }
    pub async fn run_source(&self, run: RunId) -> Result<RunSource, StoreError> {
        self.data.query(read::Run(self.clone(), run)).await
    }
    pub(super) async fn event_exists(&self, sequence: u64) -> Result<bool, StoreError> {
        self.data
            .query(read::EventExists(self.clone(), sequence))
            .await
    }
    pub(super) async fn tool_positions(
        &self,
        tool_use_id: &str,
        bound: Option<(u64, u64)>,
        reverse: bool,
        min_admission: u64,
        limit: u32,
    ) -> Result<Vec<maka_agent_facts::history_snapshot::SnapshotPosition>, StoreError> {
        self.data
            .query(read::ToolPositions(
                self.clone(),
                super::sql::ToolPositionWindow {
                    id: tool_use_id.to_owned(),
                    bound,
                    reverse,
                    admission: min_admission,
                    limit,
                },
            ))
            .await
    }
    pub(super) async fn resolve_tools(
        &self,
        request: super::tool_stages::Request,
    ) -> Result<super::tool_stages::Output, StoreError> {
        self.data
            .query(read::ToolStages(self.clone(), request))
            .await
    }
    pub(super) async fn items(
        &self,
        sequences: Vec<u64>,
    ) -> Result<std::collections::BTreeMap<u64, HistoryItem>, StoreError> {
        self.data.query(read::Items(self.clone(), sequences)).await
    }
    pub(super) async fn position_is_compact(
        &self,
        sequence: u64,
        item_index: u64,
    ) -> Result<bool, StoreError> {
        self.data
            .query(read::PositionIsCompact(self.clone(), sequence, item_index))
            .await
    }
    pub(super) async fn coalesced_external_delta(
        &self,
        run: RunId,
        task: maka_agent_facts::durable::ExternalTaskId,
        message_id: String,
        is_thinking: bool,
        sequence: u64,
        min_sequence: u64,
    ) -> Result<String, StoreError> {
        self.data
            .query(read::CoalescedExternalDelta(
                self.clone(),
                run,
                task,
                message_id,
                is_thinking,
                sequence,
                min_sequence,
            ))
            .await
    }
    pub async fn item(&self, sequence: u64) -> Result<Option<HistoryItem>, StoreError> {
        self.data.query(read::Item(self.clone(), sequence)).await
    }
    pub(in crate::session_history) async fn imported_reference(
        &self,
        ordinal: u64,
    ) -> Result<ContentRef, StoreError> {
        self.data
            .query(read::ImportedReference(self.clone(), ordinal))
            .await
    }
    pub async fn imported_message(
        &self,
        ordinal: u64,
    ) -> Result<maka_agent_facts::history_snapshot::ImportedMessage, StoreError> {
        self.data
            .query(read::ImportedItem(self.clone(), ordinal))
            .await
    }
    pub(super) async fn query_main_model_usage(
        &self,
        query: super::metrics::ReadSnapshotMainModelUsage,
        stop: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<
        (
            Option<maka_agent_facts::model::ModelUsage>,
            Option<maka_agent_facts::model::PromptCacheUsage>,
        ),
        StoreError,
    > {
        run_with_snapshot_rebuild(stop, || self.data.query(query.clone())).await
    }
    pub(super) async fn query_request_traces(
        &self,
        query: super::metrics::ReadRequestTraces,
        stop: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<super::metrics::ModelRequestTracePage, StoreError> {
        run_with_snapshot_rebuild(stop, || self.data.query(query.clone())).await
    }
    pub(super) async fn query_request_trace_by_attempt(
        &self,
        query: super::metrics::ReadRequestTraceByAttempt,
        stop: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<Option<super::metrics::ModelRequestTrace>, StoreError> {
        run_with_snapshot_rebuild(stop, || self.data.query(query.clone())).await
    }
    pub async fn all_contents_available(
        &self,
        run: RunId,
        references: Vec<ContentRef>,
    ) -> Result<bool, StoreError> {
        self.data
            .query(read::AllContentsAvailable(self.clone(), run, references))
            .await
    }
    pub async fn view_at(&self, run: RunId) -> Result<crate::fold::RunView, StoreError> {
        self.data.query(read::View(self.clone(), run)).await
    }
    pub(super) async fn recovery_failure_at(
        &self,
        run: RunId,
        sequence: u64,
    ) -> Result<Option<String>, StoreError> {
        self.data
            .query(read::RecoveryFailureAt(self.clone(), run, sequence))
            .await
    }
    pub(super) async fn executor_view(
        &self,
        run: RunId,
    ) -> Result<
        (
            std::sync::Arc<crate::fold::RunView>,
            std::sync::Arc<ExecutorTranscript>,
        ),
        StoreError,
    > {
        self.data.query(read::ExecutorView(self.clone(), run)).await
    }
    pub(super) async fn final_attempt(
        &self,
        run: RunId,
    ) -> Result<Option<ModelAttemptId>, StoreError> {
        run_with_snapshot_rebuild(None, || {
            self.data.query(read::FinalAttempt(self.clone(), run))
        })
        .await
    }
    pub(super) async fn reported_model(
        &self,
        run: RunId,
        step: StepId,
        attempt: ModelAttemptId,
    ) -> Result<Option<String>, StoreError> {
        run_with_snapshot_rebuild(None, || {
            self.data
                .query(read::ReportedModel(self.clone(), run, step, attempt))
        })
        .await
    }
    pub async fn terminated(
        &self,
        run: RunId,
        stop: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<Option<(UnixMillis, Terminal)>, StoreError> {
        run_with_snapshot_rebuild(stop, || {
            self.data.query(read::Terminated(self.clone(), run))
        })
        .await
    }
    pub async fn history(
        &self,
        run: RunId,
        after_revision: u64,
        limit: u32,
    ) -> Result<Vec<RecordedFact>, StoreError> {
        self.data
            .query(read::History(self.clone(), run, after_revision, limit))
            .await
    }
    pub async fn tool_call(
        &self,
        run: RunId,
        key: &ToolKey,
    ) -> Result<maka_agent_facts::model::ModelToolCall, StoreError> {
        self.data
            .query(read::ToolCall(self.clone(), run, key.clone()))
            .await
    }
    pub async fn request(&self, run: RunId, step: StepId) -> Result<RequestSpec, StoreError> {
        self.data
            .query(read::Request(self.clone(), run, step))
            .await
    }
    pub async fn artifact(
        &self,
        owner: RunOwner,
        session: String,
        run: Option<RunId>,
        id: String,
    ) -> Result<Option<PublishedArtifact>, StoreError> {
        self.data
            .query(read::ArtifactMetadata(
                self.clone(),
                owner,
                session,
                run,
                id,
            ))
            .await
    }
    pub async fn with_payload<T: Send + 'static>(
        &self,
        reference: &ContentRef,
        consume: impl FnOnce(&mut dyn std::io::Read) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        self.data
            .query(read::Content(
                self.clone(),
                None,
                reference.clone(),
                consume,
            ))
            .await
    }
    /// Model projection follows the explicit immutable source boundary; history
    /// and exported snapshots still retain every earlier imported message.
    pub async fn model_messages(
        &self,
        after: Option<u64>,
        limit: u32,
    ) -> Result<ImportedPage, StoreError> {
        let Origin::Imported { model_start, .. } = self.manifest().await?.origin else {
            return Err(invalid("model messages require an imported source"));
        };
        self.imported(
            after.max(model_start.and_then(|start| start.checked_sub(1))),
            limit,
        )
        .await
    }

    pub async fn imported(
        &self,
        after: Option<u64>,
        limit: u32,
    ) -> Result<ImportedPage, StoreError> {
        self.data
            .query(read::Imported(self.clone(), after, limit))
            .await
    }
    pub async fn with_imported_content<T: Send + 'static>(
        &self,
        ordinal: u64,
        reference: &ContentRef,
        consume: impl FnOnce(&mut dyn std::io::Read) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        self.data
            .query(read::ImportedContent(
                self.clone(),
                ordinal,
                reference.clone(),
                consume,
            ))
            .await
    }
    pub async fn chunk(
        &self,
        reference: &ContentRef,
        offset: u64,
        limit: u32,
    ) -> Result<Vec<u8>, StoreError> {
        self.data
            .query(read::Chunk(self.clone(), reference.clone(), offset, limit))
            .await
    }
    pub async fn sources(
        &self,
        sequence: u64,
        after: Option<u64>,
        limit: u32,
    ) -> Result<SnapshotSources, StoreError> {
        self.data
            .query(read::Sources(self.clone(), sequence, after, limit))
            .await
    }
    pub async fn with_content<T: Send + 'static>(
        &self,
        run: RunId,
        reference: &ContentRef,
        consume: impl FnOnce(&mut dyn std::io::Read) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        self.with_pinned_content(Some(run), reference, consume)
            .await
    }

    /// Stream a specific immutable inventory reference under this snapshot's
    /// custody. Imported entries may have no originating canonical Run.
    pub async fn with_pinned_content<T: Send + 'static>(
        &self,
        run: Option<RunId>,
        reference: &ContentRef,
        consume: impl FnOnce(&mut dyn std::io::Read) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        self.data
            .query(read::Content(self.clone(), run, reference.clone(), consume))
            .await
    }
    pub async fn with_source<T: Send + 'static>(
        &self,
        sequence: u64,
        position: u64,
        reference: &ContentRef,
        consume: impl FnOnce(&mut dyn std::io::Read) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        self.data
            .query(read::SourceContent(
                self.clone(),
                sequence,
                position,
                reference.clone(),
                consume,
            ))
            .await
    }
    pub async fn artifact_chunk(
        &self,
        owner: RunOwner,
        session: String,
        run: Option<RunId>,
        id: String,
        offset: u64,
        limit: u32,
    ) -> Result<Option<crate::artifacts::ArtifactChunk>, StoreError> {
        self.data
            .query(read::ArtifactChunkQuery(
                self.clone(),
                owner,
                session,
                run,
                id,
                offset,
                limit,
            ))
            .await
    }
    pub async fn with_artifact<T: Send + 'static>(
        &self,
        owner: RunOwner,
        session: String,
        run: Option<RunId>,
        id: String,
        consume: impl FnOnce(&Artifact, &mut dyn std::io::Read) -> Result<T, StoreError>
        + Send
        + 'static,
    ) -> Result<Option<T>, StoreError> {
        self.data
            .query(read::ArtifactContent(
                self.clone(),
                owner,
                session,
                run,
                id,
                consume,
            ))
            .await
    }
}
fn bind_u64(value: u64) -> Result<i64, StoreError> {
    super::sql::bind_u64(value)
}
fn read_u64(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<u64> {
    super::sql::read_u64(row, column)
}
fn content_id(c: &Connection, reference: &ContentRef) -> Result<i64, StoreError> {
    reference.validate().map_err(invalid)?;
    c.prepare_cached(
        "SELECT id FROM contents WHERE content_sha256=? AND COALESCE(logical_bytes,length(payload))=?",
    )?.query_row(
        params![reference.digest, bind_u64(reference.bytes)?],
        |r| r.get(0),
    )
    .optional()?
    .ok_or_else(|| invalid("snapshot payload unavailable"))
}
fn pin(
    c: &Connection,
    id: SnapshotId,
    reference: &ContentRef,
    run: Option<RunId>,
) -> Result<(), StoreError> {
    pin_row(c, id, content_id(c, reference)?, run)
}
fn pin_row(c: &Connection, id: SnapshotId, row: i64, run: Option<RunId>) -> Result<(), StoreError> {
    c.prepare_cached("INSERT OR IGNORE INTO agent_history_snapshot_pins VALUES(?,?)")?
        .execute(params![id.to_string(), row])?;
    if let Some(run) = run {
        c.prepare_cached("INSERT OR IGNORE INTO agent_history_snapshot_run_refs VALUES(?,?,?)")?
            .execute(params![id.to_string(), run.to_string(), row])?;
    }
    Ok(())
}
