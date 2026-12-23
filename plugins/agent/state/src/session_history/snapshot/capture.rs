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
use super::*;
use maka_agent_facts::history_snapshot::{Continuation, ContinuationRejection};

pub(super) struct Capture(
    pub HistoryNamespace,
    pub CaptureRequest,
    pub Option<maka_event_log::root_store::SessionRevisionGuard>,
    pub Option<ContinuationCapture>,
);
impl Statement for Capture {
    type Value = ContentRef;
    type Output = ContentRef;
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let owner = serde_json::to_string(&self.0.owner)?;
        crate::cold_archive::ensure_thawed_in_tx(c, &owner, &self.0.session)?;
        let original:Option<(String,String,String,u64)>=c.query_row("SELECT s.request_json,s.owner,b.content_sha256,COALESCE(b.logical_bytes,length(b.payload)) FROM agent_history_snapshots s JOIN contents b ON b.id=s.manifest_content_id WHERE s.snapshot=?",[self.1.id.to_string()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,read_u64(r,3)?))).optional()?;
        if let Some((request, original_owner, digest, bytes)) = original {
            if original_owner != owner
                || serde_json::from_str::<CaptureRequest>(&request)? != self.1
            {
                return Err(StoreError::EventConflict);
            }
            return Ok(Prepared {
                value: ContentRef { digest, bytes },
                changed: false,
                notification: Notification::NONE,
            });
        }
        if let Some(guard) = &self.2 {
            guard.validate(c)?;
            super::super::fork::validate_current(c, &self.0, &self.1.cut)?;
        }
        let mut continuation = match &self.3 {
            Some(ContinuationCapture::Eligible(guard)) => {
                guard.validate(c)?;
                Some(match continuation_rejection(c, &owner, &self.0.session)? {
                    Some(reason) => Continuation::Unavailable { reason },
                    None => Continuation::OrdinaryNativeV1,
                })
            }
            Some(ContinuationCapture::Ineligible(reason)) => {
                Some(Continuation::Unavailable { reason: *reason })
            }
            None => None,
        };
        super::super::sql::validate_cut(c, &self.0.owner, &self.0.session, &self.1.cut)?;
        crate::recall::index::catch_up_session(c, &self.0.owner, &owner, &self.0.session)?;
        let mut builder = Builder::new(c, self.1.id);
        let mut admissions = std::collections::BTreeMap::new();
        {
            let mut statement=c.prepare_cached("SELECT s.run,f.sequence,f.body_content_id FROM agent_run_specs s JOIN agent_facts f ON f.run=s.run AND f.revision=1 WHERE s.owner=? AND s.session=? AND f.sequence<=? ORDER BY f.sequence")?;
            let mut rows = statement.query(params![
                owner,
                self.0.session,
                bind_u64(self.1.cut.through_sequence)?
            ])?;
            while let Some(row) = rows.next()? {
                let run = super::super::sql::identity(row.get(0)?)?;
                let source = super::super::sql::run_source(c, &self.0, run)?;
                if continuation == Some(Continuation::OrdinaryNativeV1)
                    && (!matches!(
                        source.spec.backend,
                        maka_agent_facts::durable::BackendSpec::Model { .. }
                            | maka_agent_facts::durable::BackendSpec::Historical {}
                    ) || matches!(
                        source.spec.trigger,
                        maka_agent_facts::durable::Trigger::Goal { .. }
                    ))
                {
                    continuation = Some(Continuation::Unavailable {
                        reason: ContinuationRejection::UnsupportedHistory,
                    });
                }
                if continuation == Some(Continuation::OrdinaryNativeV1)
                    && matches!(
                        source.spec.backend,
                        maka_agent_facts::durable::BackendSpec::Historical {}
                    )
                {
                    if let maka_agent_facts::durable::RunOrigin::Imported { source: reference } =
                        &source.spec.origin
                    {
                        pin(c, self.1.id, reference, Some(run))?;
                        let inherited: Manifest =
                            metrics_metadata::original(c, self.1.id, run, reference)?;
                        if inherited.continuation != Some(Continuation::OrdinaryNativeV1) {
                            continuation = Some(Continuation::Unavailable {
                                reason: ContinuationRejection::UncertifiedHistory,
                            });
                        }
                    } else {
                        continuation = Some(Continuation::Unavailable {
                            reason: ContinuationRejection::UncertifiedHistory,
                        });
                    }
                }
                let sequence = read_u64(row, 1)?;
                admissions.insert(
                    run,
                    (
                        source.admission.id,
                        sequence,
                        source.spec_ref.clone(),
                        false,
                    ),
                );
                builder.add(Entry::Run {
                    run,
                    admission_sequence: sequence,
                    spec: source.spec_ref,
                    admission: reference(c, row.get(2)?)?,
                })?;
            }
        }
        let namespace_id = crate::namespace::find_owner_id(c, &self.0.owner, &self.0.session)?;
        let mut prefix = super::super::sql::seed(&self.0.owner, &self.0.session)?;
        if let Some(namespace_id) = namespace_id {
            let mut statement = c.prepare_cached(
                "SELECT h.run,h.sequence,h.admission_sequence,h.step,h.attempt,f.id,f.revision,
                        f.body_content_id,h.prefix_digest,h.tool_use_id,h.fact_id,f.run,f.schema_version,
                        EXISTS(SELECT 1 FROM agent_queue_events q WHERE q.session=?2 AND q.id=f.id),
                        h.kind,b.content_sha256,COALESCE(b.logical_bytes,length(b.payload))
                 FROM agent_session_history h JOIN agent_facts f ON f.sequence=h.sequence
                 JOIN contents b ON b.id=f.body_content_id
                 JOIN agent_run_specs s ON s.run=f.run AND s.owner=?1 AND s.session=?2
                 WHERE h.namespace_id=?3 AND h.sequence<=?4 ORDER BY h.sequence",
            )?;
            let mut rows = statement.query(params![
                owner,
                self.0.session,
                namespace_id,
                bind_u64(self.1.cut.through_sequence)?
            ])?;
            while let Some(row) = rows.next()? {
                let run = super::super::sql::identity(row.get(0)?)?;
                let sequence = read_u64(row, 1)?;
                let body_id = row.get(7)?;
                let body = ContentRef {
                    digest: row.get(15)?,
                    bytes: read_u64(row, 16)?,
                };
                let tool_use_id: Option<String> = row.get(9)?;
                let fact = super::super::sql::identity(row.get(10)?)?;
                let actual_fact: FactId = super::super::sql::identity(row.get(5)?)?;
                let actual_run: RunId = super::super::sql::identity(row.get(11)?)?;
                if fact != actual_fact
                    || run != actual_run
                    || row.get::<_, u32>(12)? != SCHEMA_VERSION
                {
                    return Err(invalid(
                        "canonical history header identity differs from its original fact",
                    ));
                }
                let admission_sequence = read_u64(row, 2)?;
                let scope = super::super::HistoryScope {
                    step: row
                        .get::<_, Option<String>>(3)?
                        .map(super::super::sql::identity)
                        .transpose()?,
                    attempt: row
                        .get::<_, Option<String>>(4)?
                        .map(super::super::sql::identity)
                        .transpose()?,
                };
                let admitted = admissions
                    .get_mut(&run)
                    .ok_or_else(|| invalid("snapshot fact has no original owned Run admission"))?;
                let original: RecordedFact = super::super::sql::decode_original(c, body_id, &body)?;
                if admitted.1 != admission_sequence
                    || original.run != run
                    || original.id != fact
                    || original.schema_version != SCHEMA_VERSION
                    || original.revision != read_u64(row, 6)?
                {
                    return Err(invalid(
                        "canonical history original identity, admission or revision differs",
                    ));
                }
                super::super::sql::validate_source_fields(
                    c,
                    &original,
                    &scope,
                    &row.get::<_, String>(14)?,
                    tool_use_id.as_deref(),
                )?;
                if let Fact::RunAdmitted { spec } = &original.fact {
                    if admitted.0 != original.id
                        || admitted.1 != sequence
                        || &admitted.2 != spec
                        || admitted.3
                    {
                        return Err(invalid("snapshot Run/fact admission identities differ"));
                    }
                    admitted.3 = true;
                }
                prefix = super::super::sql::chain(&prefix, sequence, &body.digest)?;
                if prefix != super::super::sql::read_prefix_digest(row, 8)? {
                    return Err(invalid(
                        "snapshot source prefix index is incomplete; explicit history rebuild required",
                    ));
                }
                builder.add_entry(
                    Entry::Fact {
                        run,
                        sequence,
                        admission_sequence,
                        step: scope.step,
                        attempt: scope.attempt,
                        tool_use_id,
                        id: fact,
                        revision: read_u64(row, 6)?,
                        body,
                    },
                    Some((body_id, &original)),
                )?;
                if !row.get::<_, bool>(13)? {
                    continue;
                }
                let mut after = None;
                loop {
                    let page = super::super::sql::sources_at(
                        c,
                        &self.0.owner,
                        &self.0.session,
                        &self.1.cut,
                        sequence,
                        after,
                        128,
                    )?;
                    for source in page.sources {
                        builder.add(Entry::Source {
                            run,
                            sequence,
                            position: source.position,
                            source: source.request.source,
                            resources: source.request.resources,
                        })?;
                    }
                    match page.next {
                        Some(next) => after = Some(next),
                        None => break,
                    }
                }
            }
        }
        if admissions.values().any(|admission| !admission.3) {
            return Err(invalid(
                "snapshot canonical Run admission is missing from its fact inventory",
            ));
        }
        if prefix != self.1.cut.digest {
            return Err(invalid(
                "snapshot source does not reach the original captured cut",
            ));
        }
        {
            let mut runs = c.prepare_cached(
                "SELECT run FROM agent_run_specs WHERE owner=? AND session=? ORDER BY run",
            )?;
            let mut runs = runs.query(params![owner, self.0.session])?;
            let mut members = c.prepare_cached(
                "SELECT b.content_sha256,COALESCE(b.logical_bytes,length(b.payload)),r.first_sequence,
                        r.inherited=1 OR EXISTS(SELECT 1 FROM agent_run_content p WHERE p.run=r.run AND p.content_id=r.content_id),r.content_id
                 FROM agent_history_content r JOIN contents b ON b.id=r.content_id
                 WHERE r.owner=? AND r.session=? AND r.run=? AND r.first_sequence<=?
                 ORDER BY r.content_id",
            )?;
            while let Some(run) = runs.next()? {
                let run: String = run.get(0)?;
                let mut rows = members.query(params![
                    owner,
                    self.0.session,
                    run,
                    bind_u64(self.1.cut.through_sequence)?
                ])?;
                let run = super::super::sql::identity(run)?;
                while let Some(row) = rows.next()? {
                    if !row.get::<_, bool>(3)? {
                        return Err(invalid(
                            "snapshot payload lost its original Run content custody",
                        ));
                    }
                    pin_row(c, self.1.id, row.get(4)?, Some(run))?;
                    builder.append_indexed(Entry::Payload {
                        run: Some(run),
                        introduced_sequence: Some(read_u64(row, 2)?),
                        content: ContentRef {
                            digest: row.get(0)?,
                            bytes: read_u64(row, 1)?,
                        },
                    })?;
                }
            }
        }
        if let Some(namespace_id) = namespace_id {
            let mut statement=c.prepare_cached("SELECT r.run,h.sequence,a.record_json,b.content_sha256,COALESCE(b.logical_bytes,length(b.payload)),EXISTS(SELECT 1 FROM agent_run_content p WHERE p.run=r.run AND p.content_id=a.content_id) FROM agent_artifact_run_bindings r JOIN agent_facts f ON f.id=r.fact JOIN agent_session_history h ON h.sequence=f.sequence JOIN agent_artifacts a ON a.session=r.session AND a.artifact=r.artifact JOIN contents b ON b.id=a.content_id WHERE h.namespace_id=? AND h.sequence<=? ORDER BY h.sequence,r.artifact")?;
            let mut rows = statement.query(params![
                namespace_id,
                bind_u64(self.1.cut.through_sequence)?
            ])?;
            while let Some(row) = rows.next()? {
                if !row.get::<_, bool>(5)? {
                    return Err(invalid(
                        "snapshot artifact lost its original Run content custody",
                    ));
                }
                let record: PublishedArtifact = serde_json::from_str(&row.get::<_, String>(2)?)?;
                if record.payload
                    != (ContentRef {
                        digest: row.get(3)?,
                        bytes: read_u64(row, 4)?,
                    })
                {
                    return Err(invalid(
                        "snapshot artifact payload differs from its original content",
                    ));
                }
                builder.add(Entry::Artifact {
                    owner: self.0.owner.clone(),
                    session: self.0.session.clone(),
                    run: Some(super::super::sql::identity(row.get(0)?)?),
                    through_sequence: Some(read_u64(row, 1)?),
                    record,
                })?;
            }
        }
        super::positions::capture(c, &self.0, &self.1.cut, &mut builder)?;
        let mut manifest = builder.finish(Origin::Canonical {
            cut: self.1.cut.clone(),
        })?;
        if continuation == Some(Continuation::OrdinaryNativeV1) {
            let names = crate::cells::loaded(c, &self.0.session)?;
            if Manifest::valid_loaded_tools(&names) {
                manifest.loaded_tools = names;
            } else {
                continuation = Some(Continuation::Unavailable {
                    reason: ContinuationRejection::LoadedTools,
                });
            }
        }
        manifest.continuation = continuation;
        manifest.applied_role = c
            .query_row(
                "SELECT json_extract(configuration, '$.appliedRole') FROM session_control WHERE id=?1",
                params![self.0.session],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
            .map(|raw| serde_json::from_str(&raw))
            .transpose()?;
        let blob = ContentBlob::json(&manifest)?;
        let manifest_id = blob.store(c)?;
        c.execute(
            "INSERT INTO agent_history_snapshots VALUES(?,?,?,?,?)",
            params![
                self.1.id.to_string(),
                owner,
                self.0.session,
                serde_json::to_string(&self.1)?,
                manifest_id
            ],
        )?;
        pin(c, self.1.id, blob.reference(), None)?;
        metrics_metadata::validate_complete(c, self.1.id)?;
        Ok(Prepared {
            value: blob.reference().clone(),
            changed: true,
            notification: Notification::NONE,
        })
    }
    fn committed(value: Self::Value) -> Self::Output {
        value
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(
            error,
            StoreError::InvalidTransition(_)
                | StoreError::SessionBusy
                | StoreError::EventConflict
                | StoreError::SessionRevisionConflict { .. }
        )
    }
}

// Source-owned relationships must be checked on the committing connection, even
// when an earlier inventory preview found no children.
fn continuation_rejection(
    c: &Connection,
    owner: &str,
    session: &str,
) -> Result<Option<ContinuationRejection>, StoreError> {
    let reason: Option<String> = c.query_row(
        "SELECT CASE
         WHEN EXISTS(SELECT 1 FROM agent_rooms WHERE owner=?1 AND session=?2)
           OR EXISTS(SELECT 1 FROM agent_room_members WHERE member_session=?2) THEN 'room'
         WHEN EXISTS(SELECT 1 FROM agent_session_values WHERE session=?2) THEN 'saved_cell_state'
         WHEN EXISTS(SELECT 1 FROM agent_standalone_cell_events WHERE session=?2)
           OR EXISTS(SELECT 1 FROM agent_cells WHERE session=?2 AND run IS NULL) THEN 'standalone_cell'
         WHEN EXISTS(SELECT 1 FROM session_control WHERE id=?2 AND archived=1) THEN 'archived'
         WHEN EXISTS(SELECT 1 FROM session_control WHERE json_extract(configuration,'$.parentSessionId')=?2)
           OR EXISTS(SELECT 1 FROM session_control WHERE id=?2 AND json_extract(configuration,'$.parentSessionId') IS NOT NULL)
           OR EXISTS(SELECT 1 FROM agent_catalog_controls WHERE owner=?1 AND
             (session=?2 AND lineage IS NOT NULL OR
              json_extract(lineage,'$.origin.parent_session_id')=?2 OR
              json_extract(lineage,'$.branch.parent_session_id')=?2 OR
              json_extract(lineage,'$.parent_session_id')=?2 OR
              json_extract(lineage,'$.root_session_id')=?2)) THEN 'related_session'
         END",
        params![owner, session],
        |row| row.get(0),
    )?;
    reason
        .map(|reason| {
            serde_json::from_value(serde_json::Value::String(reason)).map_err(StoreError::from)
        })
        .transpose()
}

pub(super) fn reference(c: &Connection, row: i64) -> Result<ContentRef, StoreError> {
    c.prepare_cached(
        "SELECT content_sha256,COALESCE(logical_bytes,length(payload)) FROM contents WHERE id=?",
    )?
    .query_row([row], |r| {
        Ok(ContentRef {
            digest: r.get(0)?,
            bytes: read_u64(r, 1)?,
        })
    })
    .map_err(Into::into)
}

pub(super) struct Builder<'a> {
    c: &'a Connection,
    id: SnapshotId,
    ordinal: u64,
    previous: Option<ContentRef>,
    entries: Vec<Entry>,
}
impl<'a> Builder<'a> {
    pub(super) fn new(c: &'a Connection, id: SnapshotId) -> Self {
        Self {
            c,
            id,
            ordinal: 0,
            previous: None,
            entries: Vec::with_capacity(PAGE_ENTRIES),
        }
    }
    pub(super) fn add(&mut self, entry: Entry) -> Result<(), StoreError> {
        self.add_entry(entry, None)
    }
    fn add_entry(
        &mut self,
        entry: Entry,
        original: Option<(i64, &RecordedFact)>,
    ) -> Result<(), StoreError> {
        index_entry(self.c, self.id, self.ordinal, &entry, original)?;
        self.append_indexed(entry)
    }
    fn append_indexed(&mut self, entry: Entry) -> Result<(), StoreError> {
        self.ordinal = self
            .ordinal
            .checked_add(1)
            .ok_or_else(|| invalid("snapshot inventory ordinal exhausted"))?;
        self.entries.push(entry);
        if self.entries.len() == PAGE_ENTRIES {
            self.flush()?;
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<(), StoreError> {
        if self.entries.is_empty() {
            return Ok(());
        }
        let page = InventoryPage {
            previous: self.previous.take(),
            entries: std::mem::replace(&mut self.entries, Vec::with_capacity(PAGE_ENTRIES)),
        };
        page.validate().map_err(invalid)?;
        let blob = ContentBlob::json(&page)?;
        let row = blob.store(self.c)?;
        pin_row(self.c, self.id, row, None)?;
        index_page(
            self.c,
            self.id,
            self.ordinal - page.entries.len() as u64,
            blob.reference(),
        )?;
        self.previous = Some(blob.reference().clone());
        Ok(())
    }
    pub(super) fn finish(mut self, origin: Origin) -> Result<Manifest, StoreError> {
        self.flush()?;
        let objects: u64 = self.c.query_row(
            "SELECT count(*) FROM agent_history_snapshot_pins WHERE snapshot=?",
            [self.id.to_string()],
            |r| read_u64(r, 0),
        )?;
        let manifest = Manifest {
            version: SNAPSHOT_VERSION,
            id: self.id,
            origin,
            continuation: None,
            loaded_tools: Vec::new(),
            applied_role: None,
            inventory: self.previous,
            objects: objects
                .checked_add(1)
                .ok_or_else(|| invalid("snapshot object count overflow"))?,
        };
        manifest.validate().map_err(invalid)?;
        Ok(manifest)
    }
}
pub(super) fn index_page(
    c: &Connection,
    id: SnapshotId,
    first: u64,
    reference: &ContentRef,
) -> Result<(), StoreError> {
    c.execute(
        "INSERT INTO agent_history_snapshot_inventory_pages VALUES(?,?,?) ON CONFLICT(snapshot,first_ordinal) DO NOTHING",
        params![id.to_string(), bind_u64(first)?, content_id(c, reference)?],
    )?;
    Ok(())
}
pub(super) fn index_entry(
    c: &Connection,
    id: SnapshotId,
    ordinal: u64,
    entry: &Entry,
    original: Option<(i64, &RecordedFact)>,
) -> Result<(), StoreError> {
    let (kind, run, sequence, position) = match entry {
        Entry::Position { row, compact } => {
            super::positions::index(c, id, row, *compact)?;
            match row {
                maka_agent_facts::history_snapshot::SnapshotPosition::Canonical {
                    run,
                    sequence,
                    item_index,
                    ..
                } => ("position", Some(*run), Some(*sequence), Some(*item_index)),
                maka_agent_facts::history_snapshot::SnapshotPosition::Imported {
                    message_ordinal,
                    part_ordinal,
                    ..
                } => (
                    "position",
                    None,
                    Some(*message_ordinal),
                    Some(*part_ordinal),
                ),
            }
        }
        Entry::Run {
            run,
            admission_sequence,
            ..
        } => ("run", Some(*run), Some(*admission_sequence), None),
        Entry::Fact { run, sequence, .. } => ("fact", Some(*run), Some(*sequence), None),
        Entry::Source {
            run,
            sequence,
            position,
            ..
        } => ("source", Some(*run), Some(*sequence), Some(*position)),
        Entry::Artifact {
            run,
            through_sequence,
            ..
        } => ("artifact", *run, *through_sequence, None),
        Entry::Imported { ordinal, .. } => ("imported", None, None, Some(*ordinal)),
        Entry::Payload { run, content, .. } => return pin(c, id, content, *run),
    };
    if let Some((body_id, _)) = original {
        pin_row(c, id, body_id, run)?;
    } else {
        for reference in entry.content_refs() {
            pin(c, id, reference, run)?;
        }
    }
    let historical = if let Entry::Run { run, spec, .. } = entry {
        let value: RunSpec = read::decode_registered(c, id, spec, Some(*run))?;
        super::super::sql::historical_backend(&value)?
    } else {
        false
    };
    let (fact_kind, model_metadata) = super::metrics_metadata::classify(
        c,
        id,
        entry,
        super::metrics_metadata::IndexPhase::Inventory(original.map(|(_, record)| record)),
    )?;
    c.prepare_cached(
        "INSERT INTO agent_history_snapshot_entries(snapshot,ordinal,kind,run,sequence,position,entry_json,historical,fact_kind,model_json) VALUES(?,?,?,?,?,?,?,?,?,?)",
    )?.execute(params![
            id.to_string(),
            bind_u64(ordinal)?,
            kind,
            run.map(|r| r.to_string()),
            sequence.map(bind_u64).transpose()?,
            position.map(bind_u64).transpose()?,
            serde_json::to_string(entry)?,
            historical,
            fact_kind,
            model_metadata.as_ref().map(serde_json::to_string).transpose()?
        ],
    )?;
    Ok(())
}
