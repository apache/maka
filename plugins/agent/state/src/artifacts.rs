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

//! Agent-owned immutable material on the original Root. Tool metadata is
//! canonical only in ToolReturn; pre-Run uploads/copies have their own session
//! registration. None of these read scopes is an execution or permission grant.
use crate::store::invalid;
use maka_agent_facts::{
    artifact::{Artifact, PublishedArtifact},
    durable::*,
};
use maka_event_log::{
    StoreError,
    root_store::{DataChange, DataWriter},
};
use serde::{Deserialize, Serialize};
use std::{io::Read, sync::Arc};

mod cell;
mod input;
mod read;
mod session;
mod tool;
pub(crate) use input::{admit, pin_request_with_encoding};
pub(crate) use session::Registration;
pub(crate) use tool::{ArtifactBatch, append, bind_projected_facts, rebuild};

pub const COPY_REJECTED: &str = "canonical_copy_rejected";

/// Trusted native readers supply the exact original producer and captured cut.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArtifactScope {
    pub owner: RunOwner,
    pub session: String,
    pub run: RunId,
    pub through: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionScope {
    pub owner: RunOwner,
    pub session: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ArtifactReadScope {
    Run { scope: ArtifactScope },
    Session { scope: SessionScope },
}
impl From<ArtifactScope> for ArtifactReadScope {
    fn from(scope: ArtifactScope) -> Self {
        Self::Run { scope }
    }
}
impl From<SessionScope> for ArtifactReadScope {
    fn from(scope: SessionScope) -> Self {
        Self::Session { scope }
    }
}
impl ArtifactReadScope {
    fn session(&self) -> &str {
        match self {
            Self::Run { scope } => &scope.session,
            Self::Session { scope } => &scope.session,
        }
    }
    fn owner(&self) -> &RunOwner {
        match self {
            Self::Run { scope } => &scope.owner,
            Self::Session { scope } => &scope.owner,
        }
    }
}
#[derive(Clone, Debug)]
pub struct ArtifactChunk {
    pub record: PublishedArtifact,
    pub total_bytes: u64,
    pub bytes: Vec<u8>,
}

/// A source proven by an authorized native read. Not serializable, not a bearer
/// permission: copying rechecks its exact original canonical registration.
#[derive(Clone)]
pub struct CopySource {
    proof: SourceProof,
    record: PublishedArtifact,
    root: DataWriter,
}
impl CopySource {
    pub fn record(&self) -> &PublishedArtifact {
        &self.record
    }
    pub fn is_session_registration_in(&self, session_id: &str) -> bool {
        matches!(&self.proof, SourceProof::Session { scope, .. } if scope.session == session_id)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum SourceProof {
    Snapshot {
        scope: SessionScope,
        adoption: RunId,
        snapshot: maka_agent_facts::history_snapshot::SnapshotId,
        id: String,
    },
    Session {
        scope: SessionScope,
        id: String,
        registration: ContentRef,
    },
    Run {
        scope: ArtifactScope,
        id: String,
        result: ContentRef,
    },
}

/// Retain this exact command across uncertain acknowledgements. Bytes share the
/// immutable input allocation; preparation hashes them off the async executor.
#[derive(Clone)]
pub(crate) enum UploadPayload {
    Memory(Arc<Vec<u8>>),
    Stream(Arc<std::sync::Mutex<maka_event_log::content::PreparedStreamContent>>),
}

impl UploadPayload {
    fn digest_and_len(&self) -> (String, u64) {
        match self {
            Self::Memory(bytes) => (
                maka_agent_facts::artifact::content_digest(bytes),
                bytes.len() as u64,
            ),
            Self::Stream(prepared) => {
                let guard = prepared.lock().expect("prepared stream mutex poisoned");
                (guard.digest().to_owned(), guard.logical_bytes())
            }
        }
    }

    fn store(&self, c: &rusqlite::Connection, digest: &str) -> Result<(), StoreError> {
        match self {
            Self::Memory(bytes) => {
                maka_event_log::content::put(c, digest, bytes)?;
                Ok(())
            }
            Self::Stream(prepared) => {
                let mut guard = prepared.lock().expect("prepared stream mutex poisoned");
                maka_event_log::content::put_prepared_stream(c, &mut guard)?;
                Ok(())
            }
        }
    }
}

#[derive(Clone)]
pub struct Upload {
    scope: SessionScope,
    operation: String,
    logical_id: String,
    artifact: Artifact,
    payload: UploadPayload,
}
impl Upload {
    pub fn new(
        scope: SessionScope,
        operation: String,
        logical_id: String,
        artifact: Artifact,
        bytes: Vec<u8>,
    ) -> Self {
        Self {
            scope,
            operation,
            logical_id,
            artifact,
            payload: UploadPayload::Memory(Arc::new(bytes)),
        }
    }
    pub fn from_prepared_stream(
        scope: SessionScope,
        operation: String,
        logical_id: String,
        artifact: Artifact,
        prepared: maka_event_log::content::PreparedStreamContent,
    ) -> Self {
        Self {
            scope,
            operation,
            logical_id,
            artifact,
            payload: UploadPayload::Stream(Arc::new(std::sync::Mutex::new(prepared))),
        }
    }
    pub fn artifact(&self) -> &Artifact {
        &self.artifact
    }
    /// Prepare hashing and registration JSON off the SQLite thread so the upload
    /// can commit atomically inside another Statement (e.g. cross-Root delivery).
    pub fn prepare_statement(self) -> Result<PreparedUpload, StoreError> {
        use maka_event_log::writeback::Statement;
        let prepared = session::Write::upload(self).prepare()?;
        Ok(PreparedUpload(prepared))
    }
}

#[derive(Clone)]
pub struct PreparedUpload(session::Write);

impl PreparedUpload {
    pub fn artifact(&self) -> &Artifact {
        match &self.0 {
            session::Write::PreparedMaterial { registration, .. } => &registration.record.artifact,
            _ => unreachable!("PreparedUpload always wraps PreparedMaterial"),
        }
    }
    pub fn digest(&self) -> &str {
        match &self.0 {
            session::Write::PreparedMaterial { registration, .. } => {
                &registration.record.payload.digest
            }
            _ => unreachable!("PreparedUpload always wraps PreparedMaterial"),
        }
    }
    /// Clone this prepared upload for another target Session (e.g. a local Room mention),
    /// reusing the verified payload ContentRef and Arc<Vec<u8>> without re-copying or re-hashing.
    pub fn clone_for_session(
        &self,
        target_session: String,
        created_at: u64,
    ) -> Result<Self, StoreError> {
        let session::Write::PreparedMaterial { registration, .. } = &self.0 else {
            unreachable!("PreparedUpload always wraps PreparedMaterial");
        };
        let digest = &registration.record.payload.digest;
        let name = &registration.record.artifact.name;
        let dedup_key = serde_json::to_vec(&(digest, name))?;
        let logical_id = format!(
            "cross_root_{}",
            &maka_agent_facts::artifact::content_digest(&dedup_key)[7..39]
        );
        let mut artifact = registration.record.artifact.clone();
        artifact.id = maka_agent_facts::artifact::upload_artifact_id(&target_session, &logical_id);
        artifact.session_id = target_session.clone();
        artifact.turn_id = format!("upload_{logical_id}");
        artifact.created_at = created_at;
        Ok(Self(self.0.clone_prepared_for_session(
            target_session,
            logical_id,
            artifact,
        )?))
    }
}

impl maka_event_log::writeback::Statement for PreparedUpload {
    type Value = PublishedArtifact;
    type Output = PublishedArtifact;
    fn retain(&self) -> Vec<Arc<dyn Send + Sync>> {
        vec![Arc::new(self.clone())]
    }
    fn execute(
        &self,
        c: &rusqlite::Connection,
    ) -> Result<maka_event_log::writeback::Prepared<Self::Value>, StoreError> {
        self.0.execute(c)
    }
    fn committed(value: Self::Value) -> Self::Output {
        value
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        session::Write::isolated_rejection(error)
    }
}
/// Session-owned derived material such as an inspected workspace patch. The
/// native producer supplies its exact immutable provenance, not a live grant.
#[derive(Clone)]
pub struct SessionArtifactWrite {
    scope: SessionScope,
    operation: String,
    artifact: Artifact,
    payload: UploadPayload,
    provenance: crate::ContentBlob,
}
impl SessionArtifactWrite {
    pub fn new(
        scope: SessionScope,
        operation: String,
        artifact: Artifact,
        bytes: Vec<u8>,
        provenance: crate::ContentBlob,
    ) -> Self {
        Self {
            scope,
            operation,
            artifact,
            payload: UploadPayload::Memory(Arc::new(bytes)),
            provenance,
        }
    }
    pub fn from_prepared_stream(
        scope: SessionScope,
        operation: String,
        artifact: Artifact,
        prepared: maka_event_log::content::PreparedStreamContent,
        provenance: crate::ContentBlob,
    ) -> Self {
        Self {
            scope,
            operation,
            artifact,
            payload: UploadPayload::Stream(Arc::new(std::sync::Mutex::new(prepared))),
            provenance,
        }
    }
    pub fn artifact(&self) -> &Artifact {
        &self.artifact
    }
}
#[derive(Clone)]
pub struct CopyArtifact {
    recall: bool,
    source: CopySource,
    destination: SessionScope,
    operation: String,
    artifact: Artifact,
}
impl CopyArtifact {
    /// Native has authorized source reads and destination writes before preparing
    /// this command; no current workspace or latest binding is consulted here.
    pub fn new(
        source: CopySource,
        destination: SessionScope,
        operation: String,
        created_at: u64,
    ) -> Self {
        let mut artifact = source.record.artifact.clone();
        artifact.id = copy_id(&destination.session, &operation);
        artifact.session_id = destination.session.clone();
        artifact.turn_id = artifact.id.clone();
        artifact.created_at = created_at;
        Self {
            recall: false,
            source,
            destination,
            operation,
            artifact,
        }
    }
    pub fn for_recall(mut self) -> Self {
        self.recall = true;
        self
    }
    pub fn artifact(&self) -> &Artifact {
        &self.artifact
    }
}
pub fn copy_id(session: &str, operation: &str) -> String {
    let identity = serde_json::to_vec(&(session, operation)).expect("string identity serializes");
    format!(
        "attachment-copy-{}",
        &maka_agent_facts::artifact::content_digest(&identity)[7..39]
    )
}

#[derive(Clone)]
pub struct ArtifactStore {
    data: DataWriter,
}
impl ArtifactStore {
    pub fn new(data: DataWriter) -> Self {
        Self { data }
    }
    pub async fn verify_cell_image(
        &self,
        run: RunId,
        image: maka_agent_facts::tool_output::ImageOutput,
    ) -> Result<(), StoreError> {
        self.verify_cell_media(run, image, maka_agent_facts::artifact::ArtifactKind::Image)
            .await
    }
    pub async fn verify_cell_media(
        &self,
        run: RunId,
        image: maka_agent_facts::tool_output::ImageOutput,
        expected_kind: maka_agent_facts::artifact::ArtifactKind,
    ) -> Result<(), StoreError> {
        crate::cold_archive::query_run_or_thaw(
            &self.data,
            run,
            false,
            cell::VerifyImage {
                run,
                image,
                expected_kind,
            },
        )
        .await
    }
    pub async fn get(
        &self,
        scope: impl Into<ArtifactReadScope>,
        id: String,
    ) -> Result<Option<PublishedArtifact>, StoreError> {
        let scope = scope.into();
        let owner = scope.owner().clone();
        let session = scope.session().to_owned();
        crate::cold_archive::query_session_or_thaw(
            &self.data,
            &owner,
            &session,
            false,
            read::Get {
                scope: read::Scope::Bound(scope),
                id,
            },
        )
        .await
    }
    /// Metadata selection only; it does not broaden a byte reader's source scope.
    pub async fn resolve(
        &self,
        scope: SessionScope,
        id_or_prefix: String,
    ) -> Result<Option<Artifact>, StoreError> {
        let owner = scope.owner.clone();
        let session = scope.session.clone();
        crate::cold_archive::query_session_or_thaw(
            &self.data,
            &owner,
            &session,
            false,
            read::Resolve {
                scope,
                id_or_prefix,
            },
        )
        .await
    }
    pub async fn reference_descriptor(
        &self,
        scope: SessionScope,
        id: String,
    ) -> Result<Option<PublishedArtifact>, StoreError> {
        let owner = scope.owner.clone();
        let session = scope.session.clone();
        crate::cold_archive::query_session_or_thaw(
            &self.data,
            &owner,
            &session,
            false,
            read::Get {
                scope: read::Scope::Reference(scope),
                id,
            },
        )
        .await
    }
    pub async fn reference_chunk(
        &self,
        scope: SessionScope,
        id: String,
        offset: u64,
        limit: u32,
    ) -> Result<Option<ArtifactChunk>, StoreError> {
        let owner = scope.owner.clone();
        let session = scope.session.clone();
        crate::cold_archive::query_session_or_thaw(
            &self.data,
            &owner,
            &session,
            false,
            read::Chunk {
                scope: read::Scope::Reference(scope),
                id,
                offset,
                limit,
            },
        )
        .await
    }
    pub async fn chunk(
        &self,
        scope: impl Into<ArtifactReadScope>,
        id: String,
        offset: u64,
        limit: u32,
    ) -> Result<Option<ArtifactChunk>, StoreError> {
        let scope = scope.into();
        let owner = scope.owner().clone();
        let session = scope.session().to_owned();
        crate::cold_archive::query_session_or_thaw(
            &self.data,
            &owner,
            &session,
            false,
            read::Chunk {
                scope: read::Scope::Bound(scope),
                id,
                offset,
                limit,
            },
        )
        .await
    }
    pub async fn with_reference_content<T: Send + 'static>(
        &self,
        scope: SessionScope,
        id: String,
        read: impl FnOnce(&Artifact, &mut dyn Read) -> T + Send + 'static,
    ) -> Result<Option<T>, StoreError> {
        let owner = scope.owner.clone();
        let session = scope.session.clone();
        crate::cold_archive::query_session_or_thaw(
            &self.data,
            &owner,
            &session,
            false,
            read::WithContent {
                scope: read::Scope::Reference(scope),
                id,
                read,
            },
        )
        .await
    }
    /// The callback runs in the Root's existing blocking read lane and one read
    /// transaction. The SQLite BLOB is closed before this query completes.
    pub async fn with_content<T: Send + 'static>(
        &self,
        scope: impl Into<ArtifactReadScope>,
        id: String,
        read: impl FnOnce(&Artifact, &mut dyn Read) -> T + Send + 'static,
    ) -> Result<Option<T>, StoreError> {
        let scope = scope.into();
        let owner = scope.owner().clone();
        let session = scope.session().to_owned();
        crate::cold_archive::query_session_or_thaw(
            &self.data,
            &owner,
            &session,
            false,
            read::WithContent {
                scope: read::Scope::Bound(scope),
                id,
                read,
            },
        )
        .await
    }
    pub async fn with_reference_published_content<T: Send + 'static>(
        &self,
        scope: SessionScope,
        id: String,
        read: impl FnOnce(&PublishedArtifact, &mut dyn Read) -> T + Send + 'static,
    ) -> Result<Option<T>, StoreError> {
        let owner = scope.owner.clone();
        let session = scope.session.clone();
        crate::cold_archive::query_session_or_thaw(
            &self.data,
            &owner,
            &session,
            false,
            read::WithPublishedContent {
                scope: read::Scope::Reference(scope),
                id,
                read,
            },
        )
        .await
    }
    pub async fn with_published_content<T: Send + 'static>(
        &self,
        scope: impl Into<ArtifactReadScope>,
        id: String,
        read: impl FnOnce(&PublishedArtifact, &mut dyn Read) -> T + Send + 'static,
    ) -> Result<Option<T>, StoreError> {
        let scope = scope.into();
        let owner = scope.owner().clone();
        let session = scope.session().to_owned();
        crate::cold_archive::query_session_or_thaw(
            &self.data,
            &owner,
            &session,
            false,
            read::WithPublishedContent {
                scope: read::Scope::Bound(scope),
                id,
                read,
            },
        )
        .await
    }
    /// Reads original Produced provenance, including the frozen closure of copies,
    /// never a summary, live source session or current workspace. Uploads and
    /// copies without Produced provenance return `None`.
    /// The callback shares the Root's blocking read transaction and BLOB lifetime.
    pub async fn with_provenance<T: Send + 'static>(
        &self,
        scope: SessionScope,
        id: String,
        read: impl FnOnce(&Artifact, &mut dyn Read) -> T + Send + 'static,
    ) -> Result<Option<T>, StoreError> {
        let owner = scope.owner.clone();
        let session = scope.session.clone();
        crate::cold_archive::query_session_or_thaw(
            &self.data,
            &owner,
            &session,
            false,
            read::WithProvenance { scope, id, read },
        )
        .await
    }
    pub async fn copy_source(
        &self,
        scope: impl Into<ArtifactReadScope>,
        id: String,
    ) -> Result<Option<CopySource>, StoreError> {
        let scope = scope.into();
        let owner = scope.owner().clone();
        let session = scope.session().to_owned();
        crate::cold_archive::query_session_or_thaw(
            &self.data,
            &owner,
            &session,
            false,
            read::Source {
                scope: read::Scope::Bound(scope),
                id,
                root: self.data.clone(),
            },
        )
        .await
    }
    pub async fn reference_copy_source(
        &self,
        scope: SessionScope,
        id: String,
    ) -> Result<Option<CopySource>, StoreError> {
        let owner = scope.owner.clone();
        let session = scope.session.clone();
        crate::cold_archive::query_session_or_thaw(
            &self.data,
            &owner,
            &session,
            false,
            read::Source {
                scope: read::Scope::Reference(scope),
                id,
                root: self.data.clone(),
            },
        )
        .await
    }
    /// Lists artifacts produced by tools or cells during `run` in revision order.
    pub async fn list_produced_for_run(
        &self,
        scope: SessionScope,
        run: RunId,
    ) -> Result<Vec<Artifact>, StoreError> {
        let owner = scope.owner.clone();
        let session = scope.session.clone();
        crate::cold_archive::query_session_or_thaw(
            &self.data,
            &owner,
            &session,
            false,
            read::ListProducedForRun { scope, run },
        )
        .await
    }
    pub async fn upload(&self, upload: Upload) -> Result<PublishedArtifact, StoreError> {
        self.data.write(session::Write::upload(upload)).await
    }
    pub fn prepare_upload(&self, upload: Upload) -> DataChange {
        self.data.prepare(session::Write::upload(upload))
    }
    pub async fn register(
        &self,
        write: SessionArtifactWrite,
    ) -> Result<PublishedArtifact, StoreError> {
        self.data.write(session::Write::produced(write)).await
    }
    pub fn prepare_register(&self, write: SessionArtifactWrite) -> DataChange {
        self.data.prepare(session::Write::produced(write))
    }
    pub async fn copy(&self, copy: CopyArtifact) -> Result<PublishedArtifact, StoreError> {
        if !self.data.same_root(&copy.source.root) {
            return Err(invalid("artifact copy source belongs to another Root"));
        }
        self.data.write(session::Write::copy(copy)).await
    }
    pub fn prepare_copy(&self, copy: CopyArtifact) -> Result<DataChange, StoreError> {
        if !self.data.same_root(&copy.source.root) {
            return Err(invalid("artifact copy source belongs to another Root"));
        }
        Ok(self.data.prepare(session::Write::copy(copy)))
    }
    pub fn copy_statement(
        &self,
        copy: CopyArtifact,
        selected_writer: &DataWriter,
    ) -> impl maka_event_log::writeback::Statement<
        Value = PublishedArtifact,
        Output = PublishedArtifact,
    > + Clone
    + use<> {
        session::LocalCopy {
            copy,
            store: self.data.clone(),
            writer: selected_writer.clone(),
        }
    }
    pub async fn rebuild_session(&self, scope: SessionScope) -> Result<(), StoreError> {
        self.data.write(session::Rebuild(scope)).await
    }
}

fn identity(value: &str) -> Result<(), StoreError> {
    maka_agent_facts::interaction::entity_id(value).map_err(invalid)
}
fn validate_record(record: &PublishedArtifact) -> Result<(), StoreError> {
    record.artifact.validate().map_err(invalid)?;
    record.payload.validate().map_err(invalid)?;
    if record.artifact.size_bytes != record.payload.bytes {
        return Err(invalid("artifact metadata/payload length differs"));
    }
    Ok(())
}

fn to_sql_integer(value: u64) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|_| invalid("artifact integer exceeds SQLite range"))
}
fn from_sql_integer(value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| invalid("artifact SQL integer is negative"))
}
