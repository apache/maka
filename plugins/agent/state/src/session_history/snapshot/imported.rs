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
use maka_agent_facts::history_snapshot::ImportedMessage;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
};

/// Private prepared CLI capture tape. It carries actual owned bytes, not a
/// serialized content locator. Canonical exported archives use archive.rs.
pub const IMPORT_TAPE_MAGIC: &[u8] = b"MAKA-IMPORT-1\n";
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportedCaptureRequest {
    pub id: SnapshotId,
    pub source: maka_agent_facts::import::Source,
    pub fingerprint: ContentRef,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_start: Option<u64>,
}
impl SessionHistory {
    pub async fn capture_imported(
        &self,
        request: ImportedCaptureRequest,
        file: File,
        stop: tokio_util::sync::CancellationToken,
    ) -> Result<Snapshot, StoreError> {
        let reference = self
            .data
            .write(CaptureImported(
                self.namespace.clone(),
                request.clone(),
                file,
            ))
            .await?;
        let snapshot = self.bind_captured_snapshot(request.id, reference);
        snapshot.ensure_navigation(stop).await?;
        Ok(snapshot)
    }
}
struct CaptureImported(HistoryNamespace, ImportedCaptureRequest, File);
impl Statement for CaptureImported {
    type Value = ContentRef;
    type Output = ContentRef;
    fn execute(&self, c: &Connection) -> Result<Prepared<ContentRef>, StoreError> {
        let request = serde_json::to_string(&self.1)?;
        let owner = serde_json::to_string(&self.0.owner)?;
        let old:Option<(String,String,String,i64)>=c.query_row("SELECT owner,session,request_json,manifest_content_id FROM agent_history_snapshots WHERE snapshot=?",[self.1.id.to_string()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
        if let Some((old_owner, session, original, content)) = old {
            if old_owner != owner
                || session != self.0.session
                || serde_json::from_str::<serde_json::Value>(&original)?
                    != serde_json::to_value(&self.1)?
            {
                return Err(StoreError::EventConflict);
            }
            return Ok(Prepared {
                value: capture::reference(c, content)?,
                changed: false,
                notification: Notification::NONE,
            });
        }
        let mut file = &self.2;
        file.seek(SeekFrom::Start(0))?;
        let mut magic = vec![0u8; IMPORT_TAPE_MAGIC.len()];
        file.read_exact(&mut magic)?;
        if magic != IMPORT_TAPE_MAGIC {
            return Err(invalid("unsupported imported source preparation format"));
        }
        let mut builder = capture::Builder::new(c, self.1.id);
        let mut ordinal = 0u64;
        loop {
            let mut tag = [0u8; 1];
            if file.read(&mut tag)? == 0 {
                break;
            }
            match tag[0] {
                0 => {
                    let mut digest = [0u8; 32];
                    file.read_exact(&mut digest)?;
                    let bytes = number(&mut file)?;
                    let reference = ContentRef {
                        digest: format!("sha256:{}", hex::encode(digest)),
                        bytes,
                    };
                    let mut body = Frame {
                        source: file.by_ref().take(bytes),
                        hash: Sha256::new(),
                        bytes: 0,
                    };
                    // put_stream may deduplicate without consuming its reader.
                    // Input bytes still must prove possession of this frame.
                    let id = maka_event_log::content::put_stream(
                        c,
                        &reference.digest,
                        reference.bytes,
                        &mut body,
                    )?;
                    std::io::copy(&mut body, &mut std::io::sink())?;
                    if body.bytes != bytes
                        || format!("sha256:{}", hex::encode(body.hash.finalize()))
                            != reference.digest
                    {
                        return Err(invalid(
                            "imported source frame does not match its actual bytes",
                        ));
                    }
                    c.execute(
                        "INSERT OR IGNORE INTO agent_history_snapshot_pins VALUES(?,?)",
                        params![self.1.id.to_string(), id],
                    )?;
                    builder.add(Entry::Payload {
                        run: None,
                        introduced_sequence: None,
                        content: reference,
                    })?;
                }
                1 => {
                    let bytes = number(&mut file)?;
                    let mut frame = file.by_ref().take(bytes);
                    let entry: Entry = serde_json::from_reader(&mut frame)?;
                    if frame.limit() != 0 {
                        return Err(invalid("imported source metadata frame is truncated"));
                    }
                    for reference in entry.content_refs() {
                        proved(c, self.1.id, reference)?;
                    }
                    match &entry {
                        Entry::Imported {
                            ordinal: position,
                            message,
                        } => {
                            if *position != ordinal {
                                return Err(invalid(
                                    "imported messages are not in original part order",
                                ));
                            }
                            let content = content_id(c, message)?;
                            let decoded: ImportedMessage =
                                super::super::sql::read_blob(c, content, message, |reader| {
                                    Ok(serde_json::from_reader(std::io::BufReader::new(reader))?)
                                })?;
                            if decoded.artifact_scope.owner != self.0.owner
                                || decoded.artifact_scope.session != self.0.session
                            {
                                return Err(invalid(
                                    "imported media does not use its actual copied source scope",
                                ));
                            }
                            for reference in decoded
                                .parts
                                .iter()
                                .chain(std::iter::once(&decoded.original))
                                .chain(decoded.provider_metadata.iter())
                            {
                                proved(c, self.1.id, reference)?;
                            }
                            for media in &decoded.media {
                                let rows:Vec<String>=c.prepare_cached("SELECT entry_json FROM agent_history_snapshot_entries INDEXED BY agent_history_snapshot_artifact WHERE snapshot=?1 AND kind='artifact' AND json_extract(entry_json,'$.owner')=?2 AND json_extract(entry_json,'$.session')=?3 AND json_extract(entry_json,'$.record.artifact.id')=?4 AND run IS NULL LIMIT 2")?.query_map(params![self.1.id.to_string(),serde_json::to_string(&decoded.artifact_scope.owner)?,decoded.artifact_scope.session,media],|r|r.get(0))?.collect::<Result<_,_>>()?;
                                let [raw] = rows.as_slice() else {
                                    return Err(invalid(
                                        "imported message media closure is missing or ambiguous",
                                    ));
                                };
                                let Entry::Artifact { record, .. } = serde_json::from_str(raw)?
                                else {
                                    return Err(invalid("imported media index kind corrupt"));
                                };
                                record.artifact.validate().map_err(invalid)?;
                                if record.artifact.id != *media
                                    || record.artifact.session_id != decoded.artifact_scope.session
                                    || record.artifact.size_bytes != record.payload.bytes
                                {
                                    return Err(invalid(
                                        "imported media metadata differs from its actual copied payload",
                                    ));
                                }
                                proved(c, self.1.id, &record.payload)?;
                            }
                            super::positions::imported(
                                c,
                                self.1.id,
                                *position,
                                &decoded,
                                self.1.model_start == Some(*position),
                                &mut builder,
                            )?;
                            ordinal = ordinal
                                .checked_add(1)
                                .ok_or_else(|| invalid("imported source ordinal exhausted"))?;
                        }
                        Entry::Artifact {
                            owner,
                            session,
                            run: None,
                            through_sequence: None,
                            ..
                        } if owner == &self.0.owner && session == &self.0.session => {}
                        _ => {
                            return Err(invalid(
                                "CLI source cannot install canonical executions or foreign media bindings",
                            ));
                        }
                    }
                    builder.add(entry)?;
                }
                _ => return Err(invalid("unknown imported source preparation record")),
            }
        }
        validate_model_start(c, self.1.id, self.1.model_start)?;
        proved(c, self.1.id, &self.1.fingerprint)?;
        let manifest = builder.finish(Origin::Imported {
            source: self.1.source.clone(),
            fingerprint: self.1.fingerprint.clone(),
            model_start: self.1.model_start,
        })?;
        let footer = ContentBlob::json(&manifest)?;
        footer.store(c)?;
        c.execute(
            "INSERT INTO agent_history_snapshots VALUES(?,?,?,?,?)",
            params![
                self.1.id.to_string(),
                owner,
                self.0.session,
                request,
                content_id(c, footer.reference())?
            ],
        )?;
        pin(c, self.1.id, footer.reference(), None)?;
        Ok(Prepared {
            value: footer.reference().clone(),
            changed: true,
            notification: Notification::NONE,
        })
    }
    fn committed(value: ContentRef) -> ContentRef {
        value
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(
            error,
            StoreError::InvalidTransition(_) | StoreError::EventConflict
        )
    }
}
fn number(reader: &mut dyn Read) -> Result<u64, StoreError> {
    let mut bytes = [0u8; 8];
    reader.read_exact(&mut bytes)?;
    Ok(u64::from_be_bytes(bytes))
}
fn proved(c: &Connection, id: SnapshotId, reference: &ContentRef) -> Result<(), StoreError> {
    let row = content_id(c, reference)?;
    let present:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM agent_history_snapshot_pins WHERE snapshot=? AND content_id=?)",params![id.to_string(),row],|r|r.get(0))?;
    if !present {
        return Err(invalid(
            "imported reference was not supplied by the actual prepared source bytes",
        ));
    }
    Ok(())
}
struct Frame<R> {
    source: R,
    hash: Sha256,
    bytes: u64,
}
impl<R: Read> Read for Frame<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let n = self.source.read(buffer)?;
        self.hash.update(&buffer[..n]);
        self.bytes = self
            .bytes
            .checked_add(n as u64)
            .ok_or_else(|| std::io::Error::other("imported frame length overflow"))?;
        Ok(n)
    }
}

impl SessionHistory {
    pub async fn captured_imported(
        &self,
        id: SnapshotId,
        stop: tokio_util::sync::CancellationToken,
    ) -> Result<Option<(ImportedCaptureRequest, Snapshot)>, StoreError> {
        let Some((request, manifest)) = self
            .data
            .query(CapturedImported(self.namespace.clone(), id))
            .await?
        else {
            return Ok(None);
        };
        let snapshot = self.bind_captured_snapshot(id, manifest);
        snapshot.ensure_navigation(stop).await?;
        Ok(Some((request, snapshot)))
    }
}
#[derive(Clone, Debug)]
pub struct ImportedSessions {
    pub ids: Vec<String>,
    pub next: Option<String>,
}
struct CapturedImported(HistoryNamespace, SnapshotId);
impl Query for CapturedImported {
    type Output = Option<(ImportedCaptureRequest, ContentRef)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let row:Option<(String,String,String,i64)>=c.query_row("SELECT owner,session,request_json,manifest_content_id FROM agent_history_snapshots WHERE snapshot=?",[self.1.to_string()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
        let Some((owner, session, request, manifest)) = row else {
            return Ok(None);
        };
        if owner != serde_json::to_string(&self.0.owner)? || session != self.0.session {
            return Err(invalid(
                "import capture receipt belongs to another actual namespace/session",
            ));
        }
        let request: ImportedCaptureRequest = serde_json::from_str(&request)?;
        if request.id != self.1 {
            return Err(invalid("import capture receipt identity corrupt"));
        }
        Ok(Some((request, capture::reference(c, manifest)?)))
    }
}
pub(crate) struct ImportedSessionIds(pub RunOwner, pub String, pub Option<String>, pub u32);
impl Query for ImportedSessionIds {
    type Output = ImportedSessions;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        if self.1.is_empty()
            || self.1.contains('\0')
            || self
                .2
                .as_ref()
                .is_some_and(|after| !after.starts_with(&self.1))
        {
            return Err(invalid("invalid scoped imported session page"));
        }
        let limit = super::super::sql::limit(self.3)?;
        let mut ids:Vec<String>=c.prepare_cached("SELECT DISTINCT r.session FROM agent_run_specs r JOIN agent_history_snapshot_adoptions a ON a.run=r.run JOIN agent_history_snapshots s ON s.snapshot=a.snapshot JOIN contents spec ON spec.id=r.spec_content_id JOIN contents manifest ON manifest.id=s.manifest_content_id JOIN session_control control ON control.id=r.session JOIN session_creations creation ON creation.session_id=control.id AND creation.ready=1 AND creation.visible=1 WHERE r.owner=?1 AND r.session>=?2 AND r.session<?3 AND (?4 IS NULL OR r.session>?4) AND json_extract(maka_content_text(spec.payload,spec.encoding),'$.origin.kind')='imported' AND json_extract(maka_content_text(manifest.payload,manifest.encoding),'$.origin.kind')='imported' AND NOT EXISTS(SELECT 1 FROM session_retirements retired WHERE retired.session_id=r.session AND retired.remove_session=1) ORDER BY r.session LIMIT ?5")?.query_map(params![serde_json::to_string(&self.0)?,self.1,format!("{}\u{10ffff}",self.1),self.2,limit+1],|r|r.get(0))?.collect::<Result<_,_>>()?;
        let more = ids.len() > limit as usize;
        ids.truncate(limit as usize);
        let next = if more { ids.last().cloned() } else { None };
        Ok(ImportedSessions { ids, next })
    }
}

pub(crate) const LATEST_IMPORTED_SESSIONS_BY_SOURCE_SQL: &str = "WITH candidate_snapshots AS MATERIALIZED (
    SELECT
        s.snapshot,
        s.owner,
        s.session,
        s.manifest_content_id,
        json_extract(s.request_json, '$.source.adapter') AS direct_adapter,
        json_extract(s.request_json, '$.source.sessionId') AS direct_external_id,
        json_extract(s.request_json, '$.kind') AS request_kind
    FROM agent_history_snapshots s
    WHERE s.owner = ?1
      AND s.session >= ?2
      AND s.session < ?3
      AND (
            (
                json_extract(s.request_json, '$.source.adapter') = ?4
                AND json_extract(s.request_json, '$.source.sessionId') IN (SELECT value FROM json_each(?5))
            )
            OR json_extract(s.request_json, '$.kind') = 'verified_archive'
          )
),
archive_manifests AS MATERIALIZED (
    SELECT
        c.snapshot,
        c.owner,
        c.session,
        maka_content_text(manifest.payload, manifest.encoding) AS manifest_text
    FROM candidate_snapshots c
    CROSS JOIN contents manifest ON manifest.id = c.manifest_content_id
    WHERE c.direct_adapter IS NULL
      AND c.request_kind = 'verified_archive'
),
matched_snapshots AS (
    SELECT
        c.snapshot,
        c.owner,
        c.session,
        c.direct_external_id AS external_id,
        1 AS is_direct
    FROM candidate_snapshots c
    WHERE c.direct_adapter = ?4
      AND c.direct_external_id IN (SELECT value FROM json_each(?5))
    UNION ALL
    SELECT
        a.snapshot,
        a.owner,
        a.session,
        json_extract(a.manifest_text, '$.origin.source.sessionId') AS external_id,
        0 AS is_direct
    FROM archive_manifests a
    WHERE json_extract(a.manifest_text, '$.origin.kind') = 'imported'
      AND json_extract(a.manifest_text, '$.origin.source.adapter') = ?4
      AND json_extract(a.manifest_text, '$.origin.source.sessionId') IN (SELECT value FROM json_each(?5))
)
SELECT
    m.external_id,
    m.session
FROM matched_snapshots m
CROSS JOIN session_control control ON control.id = m.session
CROSS JOIN session_creations creation
    ON creation.session_id = control.id
   AND creation.ready = 1
   AND creation.visible = 1
WHERE NOT EXISTS (
        SELECT 1
        FROM session_retirements retired
        WHERE retired.session_id = m.session
          AND retired.remove_session = 1
    )
  AND (
        EXISTS (
            SELECT 1
            FROM agent_run_specs r
            CROSS JOIN agent_history_snapshot_adoptions adopt ON adopt.run = r.run
            WHERE r.owner = m.owner
              AND r.session = m.session
              AND adopt.snapshot = m.snapshot
              AND (
                    m.is_direct = 1
                    OR EXISTS (
                        SELECT 1
                        FROM contents spec
                        WHERE spec.id = r.spec_content_id
                          AND json_extract(maka_content_text(spec.payload, spec.encoding), '$.origin.kind') = 'imported'
                    )
                  )
        )
        OR (
            EXISTS (
                SELECT 1
                FROM agent_session_archives ar
                WHERE ar.owner = m.owner
                  AND ar.session = m.session
            )
            AND (
                  m.is_direct = 1
                  OR EXISTS (
                      SELECT 1
                      FROM agent_run_specs r
                      CROSS JOIN contents spec ON spec.id = r.spec_content_id
                      WHERE r.owner = m.owner
                        AND r.session = m.session
                        AND json_extract(maka_content_text(spec.payload, spec.encoding), '$.origin.kind') = 'imported'
                  )
                )
           )
      )
ORDER BY control.archived ASC, control.created_at DESC, control.updated_at DESC, m.session DESC";

pub(crate) struct LatestImportedSessionsBySource {
    pub owner: RunOwner,
    pub prefix: String,
    pub adapter: String,
    pub external_session_ids: Vec<String>,
}
impl Query for LatestImportedSessionsBySource {
    type Output = std::collections::HashMap<String, String>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        if self.prefix.is_empty() || self.prefix.contains('\0') || self.adapter.is_empty() {
            return Err(invalid("invalid scoped imported session lookup"));
        }
        let mut matches = std::collections::HashMap::new();
        if self.external_session_ids.is_empty() {
            return Ok(matches);
        }
        let ids_json = serde_json::to_string(&self.external_session_ids)?;
        let owner_json = serde_json::to_string(&self.owner)?;
        let upper = format!("{}\u{10ffff}", self.prefix);
        // Drive strictly from agent_history_snapshots (plaintext request_json for
        // direct imports, single-decode materialized CTE only for verified_archive
        // rows) so SQLite never scans agent_run_specs across the owner without
        // ANALYZE, and preserve matches when hot adoptions are evicted by cold archive.
        let mut statement = c.prepare_cached(LATEST_IMPORTED_SESSIONS_BY_SOURCE_SQL)?;
        let rows = statement.query_map(
            params![owner_json, self.prefix, upper, self.adapter, ids_json],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )?;
        for row in rows {
            let (external_id, session_id) = row?;
            matches.entry(external_id).or_insert(session_id);
        }
        Ok(matches)
    }
}

pub(super) fn validate_model_start(
    c: &Connection,
    snapshot: SnapshotId,
    start: Option<u64>,
) -> Result<(), StoreError> {
    let Some(start) = start else { return Ok(()) };
    let raw: Option<String> = c.query_row(
        "SELECT entry_json FROM agent_history_snapshot_entries WHERE snapshot=? AND kind='imported' AND position=?",
        params![snapshot.to_string(), bind_u64(start)?], |row| row.get(0),
    ).optional()?;
    let Some(Entry::Imported { message, .. }) =
        raw.map(|s| serde_json::from_str(&s)).transpose()?
    else {
        return Err(invalid(
            "imported model context start is not a retained message",
        ));
    };
    let content = content_id(c, &message)?;
    let value: ImportedMessage = super::super::sql::read_blob(c, content, &message, |reader| {
        Ok(serde_json::from_reader(std::io::BufReader::new(reader))?)
    })?;
    if value.role != maka_agent_facts::history_snapshot::HistoricalRole::Context
        || value.parts.is_empty()
    {
        return Err(invalid(
            "imported model context must start with a retained context message",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_event_log::{
        RootStore,
        root::{RootNamespaces, RootOwner},
    };
    use serde_json::json;
    use std::sync::Arc;
    use uuid::Uuid;

    struct ExplainLatestImportedPlan(String, String, String, String, String);
    impl Query for ExplainLatestImportedPlan {
        type Output = Vec<String>;
        fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
            let sql = format!("EXPLAIN QUERY PLAN {LATEST_IMPORTED_SESSIONS_BY_SOURCE_SQL}");
            let mut stmt = c.prepare(&sql)?;
            let rows = stmt
                .query_map(params![self.0, self.1, self.2, self.3, self.4], |row| {
                    row.get::<_, String>(3)
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        }
    }

    #[tokio::test]
    async fn latest_imported_sessions_plan_drives_from_snapshots_without_scanning_run_specs() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root_owner = RootOwner::create(
            &temp.path().join("root"),
            &RootNamespaces {
                ownership: temp.path().join("owners"),
                control: temp.path().join("control"),
            },
        )
        .expect("root owner");
        let mut migrations = maka_event_log::ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(crate::MIGRATIONS);
        let root = RootStore::open(Arc::new(root_owner), &migrations)
            .await
            .expect("open root");
        let data = root.data_writer().expect("data writer");
        let owner_json = serde_json::to_string(&json!({
            "deployment": Uuid::new_v4(),
            "namespace": [Uuid::new_v4()]
        }))
        .expect("owner json");
        let plan = data
            .query(ExplainLatestImportedPlan(
                owner_json,
                "ma_test_".into(),
                format!("ma_test_􏿿"),
                "codex".into(),
                r#"["ext-1","ext-2"]"#.into(),
            ))
            .await
            .expect("explain query plan");
        let joined = plan.join(
            "
",
        );
        eprintln!(
            "LATEST_IMPORTED_SESSIONS_BY_SOURCE_SQL PLAN:
{joined}"
        );
        assert!(
            joined.contains("SCAN s") || joined.contains("agent_history_snapshots"),
            "plan should drive from agent_history_snapshots:
{joined}"
        );
        assert!(
            !joined.contains("SCAN r") && !joined.contains("SCAN agent_run_specs"),
            "plan must never full-scan agent_run_specs:
{joined}"
        );
        assert!(
            !joined.contains("USING INDEX agent_run_specs_history")
                || joined.contains("CORRELATED SCALAR SUBQUERY"),
            "plan must never drive from agent_run_specs_history:
{joined}"
        );
        assert!(
            !joined.contains("SCAN adopt"),
            "hot adoption check must not full-scan agent_history_snapshot_adoptions:\n{joined}"
        );
        assert!(
            joined.contains("SEARCH adopt USING INDEX sqlite_autoindex_agent_history_snapshot_adoptions_1 (run=?)"),
            "hot adoption check must look up agent_history_snapshot_adoptions by PRIMARY KEY:\n{joined}"
        );
        assert!(
            joined.contains("SEARCH r USING") && joined.contains("(owner=? AND session=?)"),
            "hot adoption check must scope agent_run_specs to the matched session:\n{joined}"
        );
        assert!(
            joined.contains("SEARCH ar USING COVERING INDEX sqlite_autoindex_agent_session_archives_1 (owner=? AND session=?)"),
            "cold archive check must use covering unique index on agent_session_archives:\n{joined}"
        );
    }
}
